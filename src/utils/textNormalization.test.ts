import { describe, expect, it } from "vitest";
import { buildSearchInitials } from "./textNormalization";

describe("buildSearchInitials", () => {
  it.each([
    ["鸭子中转", "yzzz"],
    ["Claude 中转", "claude zz"],
    ["GPT渠道1", "gptqd1"],
    ["【glm-5.2】hub", "【glm-5.2】hub"],
    ["OpenAI-备用线路", "openai-byxl"],
    ["", ""],
    ["鸭子😀中转", "yz😀zz"],
  ])("builds initials for %s", (input, expected) => {
    expect(buildSearchInitials(input)).toBe(expected);
  });
});
