# 冷却参数可配置化 — 开发文档

> 目标:把当前硬编码的 `provider:key` 通道冷却参数(尤其 5xx/503 的 **grace=0**)提升为 UI 可配置项,
> 解决「上游短暂抖动 → 第一次 503 即把所有 Key 拉黑 120s,只能手动 TimerOff」的问题。

---

## 1. 背景与问题

### 1.1 现象

503(以及全部 5xx)走的冷却轨道是 `(base=120s, cap=1800s, grace=0)`。`grace=0` 表示**第一次失败就进入冷却**,没有任何宽容窗口。上游瞬时抖动时:

1. 一个请求打到 Key,上游回 503;
2. 该 Key 立即被冷却 120s;
3. 故障转移轮到下一个 Key,同样 503 → 同样冷却;
4. 短时间内所有 Key 全部被拉黑 ~2 分钟;
5. 这 2 分钟内只能手动点 **TimerOff** 清冷却,没有自动快速恢复通道。

### 1.2 根因(代码定位)

冷却三元组 `(base, cap, grace)` 由纯函数 `key_failure_cooldown` 按错误类型硬编码返回:

`src-tauri/src/proxy/forwarder.rs:3096`

```rust
fn key_failure_cooldown(error: &ProxyError) -> (i64, i64, i64) {
    const MINUTE: i64 = 60;
    const RATE_LIMIT_GRACE_FAILURES: i64 = 3;
    match error {
        // 认证失效
        ProxyError::AuthError(_) => (10 * MINUTE, 24 * 60 * MINUTE, 0),
        ProxyError::UpstreamError { status, .. } if matches!(*status, 401 | 403) =>
            (10 * MINUTE, 24 * 60 * MINUTE, 0),
        ProxyError::UpstreamError { status, body, retry_after } => {
            // ... Retry-After / quota 分支 ...
            } else if *status == 429 {
                (30, 10 * MINUTE, RATE_LIMIT_GRACE_FAILURES)   // 瞬时 429:grace=3
            } else if *status >= 500 {
                (2 * MINUTE, 30 * MINUTE, 0)                    // ← 5xx/503:grace=0 ❗痛点
            } else {
                (MINUTE, 30 * MINUTE, 0)
            }
        }
        _ => (MINUTE, 30 * MINUTE, 0),                          // 超时/网络
    }
}
```

返回值在 `forwarder.rs:637` 被消费,透传到 DAO 的指数退避计算:

```rust
let (cooldown_base, cooldown_cap, grace_failures) = key_failure_cooldown(error);
self.router.record_key_failure(/* ... */ cooldown_base, cooldown_cap, grace_failures).await;
```

DAO 实际公式(`src-tauri/src/database/dao/provider_keys.rs:501`):

> 冷却秒数 = `min(base × 2^(已有连续失败数 − grace), cap)`;连续失败数 < grace 时**不冷却,只标 Degraded**(仍留在轮转中)。

所以 **grace 是「下场前的宽容重试次数」**。把 5xx 的 grace 从 0 调到 1~2,即可让 503 抖动期 Key 不被立刻拉黑。

---

## 2. 设计目标与方案

### 2.1 目标

- 5xx(含 503)冷却的 **base / cap / grace** 三参数可在 UI 配置,**per-app**(claude/codex/gemini 各自独立),与现有 `AppProxyConfig` 一致。
- 默认值开箱即缓解痛点:**grace 默认 1**(给一次宽容),base 120s、cap 1800s 维持现状语义。
- 向后兼容旧数据库(`ALTER TABLE ADD COLUMN` 平滑迁移)。
- 设计风格与 `AutoFailoverConfigPanel` 现有「重试与超时设置」分块完全一致。

### 2.2 暴露粒度(推荐 + 取舍)

`key_failure_cooldown` 有 5 条轨道。**全部暴露会让 UI 爆炸,违反精简原则**。按痛点聚焦,分两档:

| 档位 | 暴露参数 | 说明 |
|------|---------|------|
| **核心(本期实现)** | 5xx 轨道:`serverErrorCooldownBase` / `serverErrorCooldownCap` / `serverErrorGraceFailures` | 503 直接命中,解决核心痛点 |
| 扩展(可选,本期可不做) | 429 瞬时轨道:`rateLimitGraceFailures` 等 | 已有 grace=3,非痛点,留作后续 |

> 认证(401/403)、quota、上游显式 `Retry-After` 轨道**不暴露**:它们语义明确(坏 Key 应快退、配额需等重置、上游时间最准),开放反而易误配。

本文档按**核心档**给出完整改动;扩展档在 §9 标注挂载点。

### 2.3 数据流(改动贯穿的链路)

```
UI 输入(AutoFailoverConfigPanel.tsx)
  → TS 类型 AppProxyConfig (types/proxy.ts)
  → Tauri cmd update_proxy_config_for_app (commands/proxy.rs)
  → DAO update_proxy_config_for_app (dao/proxy.rs)
  → SQLite proxy_config 表 (schema.rs)
  ────────────────────────────────────────── 读取侧 ──────────────────────────────
  → DAO get_proxy_config_for_app → AppProxyConfig (Rust, types.rs)
  → handler_context.create_forwarder (handler_context.rs)
  → RequestForwarder::new 注入 CooldownConfig (forwarder.rs)
  → key_failure_cooldown(error, &cooldown_config) (forwarder.rs) ← 核心改造
  → router.record_key_failure → DAO 指数退避
```

---

## 3. 数据模型变更

### 3.1 新增字段(三处类型定义同步)

| SQLite 列 | Rust 字段 (`AppProxyConfig`) | TS 字段 | 类型 | 默认 |
|-----------|------------------------------|---------|------|------|
| `server_error_cooldown_base` | `server_error_cooldown_base: u32` | `serverErrorCooldownBase` | INTEGER | 120 |
| `server_error_cooldown_cap` | `server_error_cooldown_cap: u32` | `serverErrorCooldownCap` | INTEGER | 1800 |
| `server_error_grace_failures` | `server_error_grace_failures: u32` | `serverErrorGraceFailures` | INTEGER | 1 |

> ⚠️ 默认 `grace=1`(非现状的 0):开箱即给 503 一次宽容窗口。如需严格保持旧行为,可设 0,但本期推荐 1。

---

## 4. 后端改动(逐文件)

### 4.1 `src-tauri/src/database/schema.rs`

**(a) 建表语句**(`proxy_config`,约 L129):在列定义末尾(`circuit_min_requests` 之后)追加:

```sql
server_error_cooldown_base INTEGER NOT NULL DEFAULT 120,
server_error_cooldown_cap INTEGER NOT NULL DEFAULT 1800,
server_error_grace_failures INTEGER NOT NULL DEFAULT 1,
```

**(b) 旧库迁移**(`apply_schema_migrations_on_conn`,参照 L332 的 `add_column_if_missing` 模式):

```rust
Self::add_column_if_missing(conn, "proxy_config", "server_error_cooldown_base",
    "INTEGER NOT NULL DEFAULT 120")?;
Self::add_column_if_missing(conn, "proxy_config", "server_error_cooldown_cap",
    "INTEGER NOT NULL DEFAULT 1800")?;
Self::add_column_if_missing(conn, "proxy_config", "server_error_grace_failures",
    "INTEGER NOT NULL DEFAULT 1")?;
```

> seed INSERT(L150)可不改:三个新列有 DEFAULT,`INSERT OR IGNORE` 缺列即落默认值。如需 per-app 差异化默认,再在 seed 里显式给值。

### 4.2 `src-tauri/src/proxy/types.rs`

`AppProxyConfig` struct(L169)末尾追加三字段:

```rust
/// 5xx 冷却起步秒数
pub server_error_cooldown_base: u32,
/// 5xx 冷却上限秒数
pub server_error_cooldown_cap: u32,
/// 5xx 冷却宽限次数(连续失败 < 此值时不冷却,仅 Degraded)
pub server_error_grace_failures: u32,
```

### 4.3 `src-tauri/src/database/dao/proxy.rs`

**(a) `get_proxy_config_for_app`**(L215):
- SELECT 列表追加三列(L224);
- row 映射追加 `row.get::<_, i32>(12)? as u32` 等(L232 区块);
- fallback 默认值结构体(L256)追加 `server_error_cooldown_base: 120, server_error_cooldown_cap: 1800, server_error_grace_failures: 1`。

**(b) `update_proxy_config_for_app`**(L275):
- UPDATE SET 追加 `server_error_cooldown_base = ?13, server_error_cooldown_cap = ?14, server_error_grace_failures = ?15`;
- `params!` 追加对应三个 `config.xxx as i32`。

### 4.4 `src-tauri/src/proxy/forwarder.rs` — 核心改造

**(a) 新增 `CooldownConfig`**(可参照 `CircuitBreakerConfig::from(&AppProxyConfig)` 模式,见 `circuit_breaker.rs:51`):

```rust
#[derive(Debug, Clone, Copy)]
pub struct CooldownConfig {
    pub server_error_base: i64,
    pub server_error_cap: i64,
    pub server_error_grace: i64,
}

impl Default for CooldownConfig {
    fn default() -> Self {
        Self { server_error_base: 120, server_error_cap: 1800, server_error_grace: 1 }
    }
}

impl From<&AppProxyConfig> for CooldownConfig {
    fn from(c: &AppProxyConfig) -> Self {
        Self {
            server_error_base: c.server_error_cooldown_base as i64,
            server_error_cap: c.server_error_cooldown_cap as i64,
            server_error_grace: c.server_error_grace_failures as i64,
        }
    }
}
```

**(b) 改造 `key_failure_cooldown`**(L3096)签名加 `cfg: &CooldownConfig`,仅 5xx 分支用配置值:

```rust
fn key_failure_cooldown(error: &ProxyError, cfg: &CooldownConfig) -> (i64, i64, i64) {
    // ... 其余轨道不变 ...
            } else if *status >= 500 {
                (cfg.server_error_base, cfg.server_error_cap, cfg.server_error_grace)
            } else {
    // ...
    // 末尾超时/网络分支若也想跟随 5xx 配置,可一并用 cfg;否则保持原 (MINUTE, 30*MINUTE, 0)
}
```

**(c) `RequestForwarder` 结构体**(L191)新增字段 `cooldown_config: CooldownConfig`。

**(d) `RequestForwarder::new`**(L290)新增入参 `cooldown_config: CooldownConfig`,存入 struct。

**(e) 调用点**(L637)改为:

```rust
let (cooldown_base, cooldown_cap, grace_failures) =
    key_failure_cooldown(error, &self.cooldown_config);
```

**(f) 测试构造器**(`test_forwarder_with_db`,L3610)struct literal 追加 `cooldown_config: CooldownConfig::default()`。

### 4.5 `src-tauri/src/proxy/handler_context.rs`

`create_forwarder`(L223):在 `RequestForwarder::new(...)`(L248)末尾追加实参:

```rust
CooldownConfig::from(&self.app_config),
```

> `self.app_config` 即 `AppProxyConfig`,此处已可用。注意:**冷却配置不受 `auto_failover_enabled` 开关影响**——即使故障转移关闭(max_retries=0),`record_key_failure` 仍会执行,冷却仍应按配置生效。

### 4.6 `src-tauri/src/commands/proxy.rs`

`update_proxy_config_for_app`(L126)接收的 `config: AppProxyConfig` 已含新字段(serde 自动反序列化),**无需改函数体**;确认 `CircuitBreakerConfig::from(&config)` 等旁路逻辑不受影响即可。

---

## 5. 前端改动(逐文件)

### 5.1 `src/types/proxy.ts`

`AppProxyConfig` interface(L107)追加:

```ts
serverErrorCooldownBase: number;
serverErrorCooldownCap: number;
serverErrorGraceFailures: number;
```

### 5.2 `src/components/proxy/AutoFailoverConfigPanel.tsx`

在现有「重试与超时设置」分块(L179)**之后**,新增一个**同款样式**的「冷却策略」分块。复用现有 `formData` 字符串状态模式、`parseNum`、`checkRange` 校验:

**(a) `formData` 初始 & `useEffect` 同步**(L25 / L32 / L139)追加三键:

```ts
serverErrorCooldownBase: "120",
serverErrorCooldownCap: "1800",
serverErrorGraceFailures: "1",
```

**(b) `ranges`**(L54)追加:

```ts
serverErrorCooldownBase: { min: 1, max: 600 },
serverErrorCooldownCap: { min: 1, max: 7200 },
serverErrorGraceFailures: { min: 0, max: 10 },
```

**(c) `raw` 解析 + `checkRange`**(L62 / L81)追加对应三项。

**(d) `updateConfig.mutateAsync` 入参**(L114)追加三字段透传。

**(e) JSX 新分块**(插在 L289 `</div>` 之后,L291 操作按钮之前),结构镜像现有分块:

```tsx
<div className="space-y-3 rounded-lg border border-border/60 bg-muted/30 p-3">
  <h4 className="text-sm font-semibold">
    {t("proxy.autoFailover.cooldownSettings", "冷却策略(5xx/503)")}
  </h4>
  <p className="flex items-start gap-1.5 text-xs text-muted-foreground">
    <Info className="mt-0.5 h-3.5 w-3.5 flex-shrink-0" />
    <span>{t("proxy.autoFailover.cooldownInfo",
      "上游 5xx(含 503)失败时:连续失败次数未达「宽限次数」前不冷却,只降权重试;超过后按「起步秒数 × 2^N」指数退避,封顶「上限秒数」。宽限设 0 = 第一次失败即冷却。")}</span>
  </p>
  <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
    {/* 宽限次数 */}
    <div className="space-y-1.5">
      <Label htmlFor={`serverErrorGrace-${appType}`}>
        {t("proxy.autoFailover.serverErrorGrace", "5xx 宽限次数")}</Label>
      <Input id={`serverErrorGrace-${appType}`} type="number" min="0" max="10"
        value={formData.serverErrorGraceFailures}
        onChange={(e) => setFormData({ ...formData, serverErrorGraceFailures: e.target.value })}
        disabled={isDisabled} />
      <p className="text-xs text-muted-foreground">
        {t("proxy.autoFailover.serverErrorGraceHint", "连续 5xx 几次后才冷却(0-10),默认 1")}</p>
    </div>
    {/* 起步秒数 */}
    <div className="space-y-1.5">
      <Label htmlFor={`serverErrorBase-${appType}`}>
        {t("proxy.autoFailover.serverErrorBase", "5xx 起步冷却(秒)")}</Label>
      <Input id={`serverErrorBase-${appType}`} type="number" min="1" max="600"
        value={formData.serverErrorCooldownBase}
        onChange={(e) => setFormData({ ...formData, serverErrorCooldownBase: e.target.value })}
        disabled={isDisabled} />
      <p className="text-xs text-muted-foreground">
        {t("proxy.autoFailover.serverErrorBaseHint", "首次冷却时长,范围 1-600 秒,默认 120")}</p>
    </div>
    {/* 上限秒数 */}
    <div className="space-y-1.5">
      <Label htmlFor={`serverErrorCap-${appType}`}>
        {t("proxy.autoFailover.serverErrorCap", "5xx 冷却上限(秒)")}</Label>
      <Input id={`serverErrorCap-${appType}`} type="number" min="1" max="7200"
        value={formData.serverErrorCooldownCap}
        onChange={(e) => setFormData({ ...formData, serverErrorCooldownCap: e.target.value })}
        disabled={isDisabled} />
      <p className="text-xs text-muted-foreground">
        {t("proxy.autoFailover.serverErrorCapHint", "指数退避封顶,范围 1-7200 秒,默认 1800")}</p>
    </div>
  </div>
</div>
```

---

## 6. i18n

为 5 个 locale 文件补 key(`src/i18n/locales/{zh,en,ja,ru,zh-TW}.json`),挂在 `proxy.autoFailover` 下:

`cooldownSettings` / `cooldownInfo` / `serverErrorGrace` / `serverErrorGraceHint` / `serverErrorBase` / `serverErrorBaseHint` / `serverErrorCap` / `serverErrorCapHint`。

> 组件已对每个 `t(key, "中文兜底")` 提供 defaultValue,缺翻译不会崩;但应至少补 `zh.json` 与 `en.json`。

---

## 7. 测试

### 7.1 Rust 单元测试(`forwarder.rs` 测试模块)

现有相关测试(需同步更新签名 `key_failure_cooldown(err)` → `key_failure_cooldown(err, &cfg)`):

- `cooldown_respects_upstream_retry_after_exactly`(L3459)
- `cooldown_keeps_legacy_tracks_for_other_errors`(L3513)— 含 `upstream_error(500,..)` 断言,需按新默认或注入 cfg 调整
- `cooldown_routes_quota_429_to_quota_track`、`cooldown_gives_transient_429_grace_before_short_backoff` 等

**新增用例**:

```rust
#[test]
fn server_error_cooldown_honors_config_grace() {
    let cfg = CooldownConfig { server_error_base: 60, server_error_cap: 900, server_error_grace: 2 };
    assert_eq!(key_failure_cooldown(&upstream_error(503, None, None), &cfg), (60, 900, 2));
}

#[test]
fn server_error_cooldown_default_grace_is_one() {
    let cfg = CooldownConfig::default();
    let (_, _, grace) = key_failure_cooldown(&upstream_error(503, None, None), &cfg);
    assert_eq!(grace, 1);  // 默认给一次宽容,503 抖动不立即拉黑
}
```

> 端到端「grace 生效」已有覆盖:`provider_keys.rs` 测试(L655 区块)验证 grace 前不冷却、之后指数推进;只要冷却值正确透传即沿用。

### 7.2 DAO 测试

`get/update_proxy_config_for_app` round-trip 断言新增三字段读写一致。

### 7.3 手动验收

1. 启动应用,Claude/Codex/Gemini 三 tab 各自能看到「冷却策略」分块,默认值 1/120/1800;
2. 改 grace=2 保存 → 重启应用仍生效(落库);
3. 构造上游 503(可用 mock provider 或断网某渠道),观察前 2 次 503 该 Key **不进冷却仅 Degraded**,第 3 次才冷却;
4. 越界输入(如 grace=99)触发现有 `validationFailed` toast。

---

## 8. 迁移与兼容性

- **旧库升级**:`add_column_if_missing` 幂等,缺列补默认值,不破坏既有数据。
- **DB 备份/恢复**:确认 `src-tauri/src/database/backup.rs` 若有 `proxy_config` 列白名单,需同步加三列(grep `proxy_config` 核对)。
- **行为变更提示**:默认 grace 0→1 会改变 503 处理。如要求**零行为变更**,把默认改回 0(建表 DEFAULT、迁移 DEFAULT、Rust/TS fallback 四处一并改),交由用户在 UI 手动调高。

---

## 9. 工作量、风险与扩展

| 项 | 评估 |
|----|------|
| 工作量 | 后端 6 文件 + 前端 2 文件 + i18n 5 文件;约半天 |
| 主风险 | `key_failure_cooldown` 签名变更牵动多个测试,需全量编译 + `cargo test` 回归 |
| 次风险 | DAO 列序号(`?13/?14/?15`、`row.get(12..)`)易错位,逐一核对 |

**扩展挂载点(本期不做)**:若后续要把 429 瞬时轨道 grace(现硬编码 `RATE_LIMIT_GRACE_FAILURES=3`,L3099)也开放,在 `CooldownConfig` 加 `rate_limit_grace` 字段,沿本文档同样链路扩展即可。

---

## 10. 改动文件清单(checklist)

- [ ] `src-tauri/src/database/schema.rs` — 建表列 + 迁移
- [ ] `src-tauri/src/proxy/types.rs` — `AppProxyConfig` 三字段
- [ ] `src-tauri/src/database/dao/proxy.rs` — get/update SELECT/UPDATE/params/fallback
- [ ] `src-tauri/src/proxy/forwarder.rs` — `CooldownConfig` + `key_failure_cooldown` + `new` + 调用点 + 测试构造器
- [ ] `src-tauri/src/proxy/handler_context.rs` — `create_forwarder` 传参
- [ ] `src-tauri/src/database/backup.rs` — 核对列白名单(如有)
- [ ] `src/types/proxy.ts` — interface 三字段
- [ ] `src/components/proxy/AutoFailoverConfigPanel.tsx` — 新分块 + 状态 + 校验 + 透传
- [ ] `src/i18n/locales/{zh,en,ja,ru,zh-TW}.json` — 8 个 key
- [ ] `cargo test` + 手动验收

---

# 第二部分:让普通 Provider 选用 anyrouter 式处理逻辑

> 需求:anyrouter 与其他 Provider 对 503/429 的处理逻辑完全不同。增加一个**开关**,
> 让当前 Provider 也能选择「按 anyrouter 那套」处理 429/500/503。

## 11. anyrouter 到底特殊在哪(行为拆解)

`is_anyrouter` 命中后(识别见 `forwarder.rs:2957` `is_anyrouter_channel`,靠 **provider 名含 "anyrouter" 或 base_url 命中两个已知域名**),触发**三块互相独立**的行为。这是设计开关的关键——它们不是一个整体:

| # | 行为 | 代码位置 | 对普通 Provider 是否适合开放 |
|---|------|---------|------------------------------|
| **A** | **429/500/503 不计入冷却与熔断**(`skip_failure_marking`):限流/不可用不当作 key/通道故障,只中性释放 permit,不冷却、不降熔断健康度、不清会话亲和 | `forwarder.rs:1479`、`1494`、`1545` | ✅ **核心**,正是用户要的「别一抖动就拉黑」 |
| **B** | **单请求内轮转重试**(`anyrouter_retry` / `move_to_next_anyrouter_attempt`):429/5xx 时在同请求内反复轮转重试,预算独立于 `max_retries`(给到 50 次 / 总等待 120s),间隔线性爬升 250ms→2.5s,尊重 `Retry-After`(单次封顶 30s) | `forwarder.rs:763`、`1516`、`2919`、`2932` | ✅ 可开放,但 **B 依赖 A** |
| **C** | **anyrouter 专属协议适配**:注入 `context-1m` beta、Claude `/v1/messages` 注入 adaptive thinking、Codex `invalid_responses_request` 剥离加密推理重试 | `forwarder.rs:1987`、`1805`、`849` | ❌ **不开放**:这是 anyrouter 上游的私有协议要求,套到别的上游会破坏请求 |

**结论**:开关只接管 **A + B**(故障容忍 + 轮转重试),**绝不碰 C**(协议适配仍严格限定真正的 anyrouter 渠道)。

> ⚠️ 关键风险:行为 B 的轮转重试**对真 anyrouter 是安全的**,因为其后端是分钟级账号轮转、稍候即恢复。普通上游若回 503 是真宕机,50 次轮转重试可能放大压力。因此**默认关闭**,且文档建议把「轮转预算」也做成可调或复用第一部分的冷却配置,避免照搬 anyrouter 的激进常量。

## 12. 设计方案

### 12.1 开关载体

per-provider 配置,挂 `ProviderMeta`(与 `isFullUrl` / `headerRules` 同款先例,见 `provider.rs:786`)。新增:

```rust
/// 故障处理模式:对 429/500/503 是否按「瞬时可重试」处理
/// (不计入 key/通道冷却与熔断 + 单请求内轮转重试)。anyrouter 渠道恒为 true。
#[serde(rename = "transientFailoverMode", skip_serializing_if = "Option::is_none")]
pub transient_failover_mode: Option<bool>,
```

> 命名用中性的 `transientFailoverMode`(而非 `anyrouterMode`),因为它是一种**通用的故障处理策略**,anyrouter 只是默认采用它的一个特例。

### 12.2 核心改造:把识别与「行为是否启用」解耦

当前代码把「是不是 anyrouter」和「要不要瞬时容错」混为一谈(`is_anyrouter` 同时驱动 A/B/C)。改造后**拆成两个判定**:

```rust
// 协议适配(C):严格限定真 anyrouter,不变
let is_anyrouter = is_anyrouter_channel(&provider.name, &base_url);

// 故障容忍 + 轮转重试(A/B):真 anyrouter 恒开,或用户为该 provider 显式开启
let transient_mode = is_anyrouter
    || provider.meta.as_ref()
        .and_then(|m| m.transient_failover_mode)
        .unwrap_or(false);
```

然后把**原先用 `is_anyrouter` 驱动 A/B 的地方,改用 `transient_mode`**;**驱动 C 的地方保持 `is_anyrouter`**:

| 位置 | 原条件 | 改后 |
|------|--------|------|
| `forwarder.rs:767` `is_anyrouter_retry_step` | `anyrouter_retry.is_rotating() && is_anyrouter` | `... && transient_mode` |
| `forwarder.rs:1479` `skip_failure_marking` | `is_anyrouter && is_transient_upstream_error(&e)` | `transient_mode && is_transient_upstream_error(&e)` |
| `forwarder.rs:1036` 轮转判定 | `is_anyrouter_channel(...)` | 需配合下方 §12.3 |
| `forwarder.rs:849`(C:Codex 剥离) | `is_anyrouter` | **保持 `is_anyrouter`** |
| `forwarder.rs:1805`/`1987`(C:thinking/beta) | `is_anyrouter` | **保持 `is_anyrouter`** |

### 12.3 轮转函数解耦(B 的关键)

`move_to_next_anyrouter_attempt`(`forwarder.rs:2932`)目前**只挑 `is_anyrouter_channel` 的 provider** 轮转。若让普通 provider 也轮转,需让它识别「开启了 transient_mode 的 provider」。

方案:给该函数传入一个判定闭包/标志,或预计算每个 `ProviderAttempt` 的 `transient_mode` 标志位:

```rust
fn move_to_next_transient_attempt(
    providers: &[ProviderAttempt],
    adapter: &dyn ProviderAdapter,
    provider_index: &mut usize,
) -> bool {
    // 把 is_anyrouter_channel(...) 替换为:
    //   is_anyrouter_channel(name, url) || provider.meta...transient_failover_mode == Some(true)
}
```

> 实现细节:`ProviderAttempt` 已带 `provider`,闭包内可直接读 `provider.meta`。最小改动是在原函数体内把判定条件扩展为「anyrouter 渠道 **或** 开启 transient_mode」,函数改名以反映泛化语义。

### 12.4 轮转预算的取舍(重要)

anyrouter 的轮转常量(`ANYROUTER_RATE_LIMIT_MAX_ATTEMPTS=50`、`TOTAL_WAIT_MS=120000`,`forwarder.rs:2896`)是为 anyrouter 后端特性调的,**普通上游不宜照搬**。两个选项:

- **选项 1(推荐,简单)**:普通 provider 开 transient_mode 时,复用同一组常量。文档标注风险,先上线再观察。
- **选项 2(稳健,工作量大)**:把轮转预算也做成可配置(per-app 或 per-provider),普通 provider 用更保守的默认(如 max_attempts=8、total_wait=15s)。

本期建议**选项 1**,§12 末尾留扩展位。

## 13. 改动清单(第二部分)

### 后端

- `src-tauri/src/provider.rs`(L786 `ProviderMeta`)— 新增 `transient_failover_mode` 字段
- `src-tauri/src/proxy/forwarder.rs`:
  - L1736 / L763 区域 — 计算 `transient_mode = is_anyrouter || meta.transient_failover_mode`
  - L767 / L1479 — `is_anyrouter` → `transient_mode`(行为 A/B)
  - L849 / L1805 / L1987 — **保持 `is_anyrouter`**(行为 C)
  - L2932 `move_to_next_anyrouter_attempt` — 扩展判定,改名 `move_to_next_transient_attempt`
  - L1036 — 同步轮转判定
- 兼容:字段 `Option<bool>` + `skip_serializing_if`,旧 provider 无此字段即 `None`→默认 false,**零行为变更**

### 前端

- `src/types.ts`(ProviderMeta 类型)— 新增 `transientFailoverMode?: boolean`
- `src/components/providers/forms/ProviderAdvancedConfig.tsx` — 新增一个开关(Switch)。复用现有 `isFullUrl` 等高级配置项的 UI 模式(开关 + 说明文案),保持设计语言一致
- i18n:补开关 label + 说明(强调:仅改变 429/5xx 容错与重试,不改变协议;激进重试有放大上游压力风险,建议仅对支持账号轮转/多后端的中转渠道开启)

### UI 文案要点(给用户的清晰说明)

> **故障容错模式(高级)**:开启后,本 Provider 遇到 429/500/503 时,**不会立即冷却拉黑**,而是在单次请求内自动轮转重试(类似 anyrouter 渠道的处理方式)。适合有多后端/账号轮转、抖动后能快速恢复的中转渠道;对单一直连上游可能放大压力,默认关闭。

## 14. 测试(第二部分)

- 单测:`is_anyrouter` 为 false 但 `transient_mode` 为 true 的 provider,503 时走 `skip_failure_marking` 分支(不冷却),可参照现有 `anyrouter_429_does_not_mark_key_cooldown_or_degraded`(L4239)改造 provider.meta 注入开关后断言相同结果
- 单测:**协议适配 C 不被误触发** —— transient_mode=true 但非 anyrouter 域名的 provider,**不应**注入 context-1m beta / adaptive thinking(防止 §11 的风险)
- 回归:真 anyrouter 渠道行为完全不变(A/B/C 全开)

## 15. 两部分的关系

- **第一部分**(冷却参数可配)解决:Key **确实该冷却时**,冷多久、宽限几次可调 —— 适用所有 Provider。
- **第二部分**(transient 模式开关)解决:某些 Provider 的 429/5xx **根本不该当故障** —— 让它走「轮转重试、不冷却」的轨道。
- 两者正交:可单独实现。建议**先做第一部分**(改动收敛、风险低、直接缓解痛点),第二部分作为进阶选项跟进。
</content>
</invoke>
