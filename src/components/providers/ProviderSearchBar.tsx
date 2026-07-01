import {
  forwardRef,
  useCallback,
  useEffect,
  useImperativeHandle,
  useRef,
  useState,
  type KeyboardEvent,
} from "react";
import { Search, X } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { cn } from "@/lib/utils";

export interface ProviderSearchBarProps {
  value: string;
  onChange: (value: string) => void;
  compact?: boolean;
}

export interface ProviderSearchBarRef {
  focus: () => void;
  expandAndFocus: () => void;
}

export const ProviderSearchBar = forwardRef<
  ProviderSearchBarRef,
  ProviderSearchBarProps
>(function ProviderSearchBar({ value, onChange, compact = false }, ref) {
  const { t } = useTranslation();
  const inputRef = useRef<HTMLInputElement>(null);
  const [isExpanded, setIsExpanded] = useState(false);
  const isInputVisible = !compact || isExpanded || value.length > 0;

  const focusInput = useCallback(() => {
    requestAnimationFrame(() => {
      inputRef.current?.focus();
      inputRef.current?.select();
    });
  }, []);

  const expandAndFocus = useCallback(() => {
    if (compact) setIsExpanded(true);
    focusInput();
  }, [compact, focusInput]);

  useImperativeHandle(ref, () => ({ focus: focusInput, expandAndFocus }), [
    focusInput,
    expandAndFocus,
  ]);

  useEffect(() => {
    if (!compact) setIsExpanded(false);
  }, [compact]);

  const handleClear = () => {
    if (compact) setIsExpanded(true);
    onChange("");
    focusInput();
  };

  const handleKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.key !== "Escape") return;

    event.preventDefault();
    if (value) {
      if (compact) setIsExpanded(true);
      onChange("");
      return;
    }

    event.currentTarget.blur();
    if (compact) setIsExpanded(false);
  };

  if (!isInputVisible) {
    return (
      <Button
        type="button"
        variant="ghost"
        size="icon"
        onClick={expandAndFocus}
        title={t("provider.searchAriaLabel")}
        aria-label={t("provider.searchAriaLabel")}
        className="h-8 w-8 rounded-lg bg-muted/50 text-muted-foreground hover:text-foreground hover:bg-black/5 dark:hover:bg-white/5"
      >
        <Search className="w-4 h-4" />
      </Button>
    );
  }

  return (
    <div
      className={cn(
        "relative flex-shrink-0 transition-all duration-200",
        compact ? "w-44" : "w-52 sm:w-60",
      )}
    >
      <Search className="absolute w-4 h-4 -translate-y-1/2 pointer-events-none left-2.5 top-1/2 text-muted-foreground" />
      <Input
        ref={inputRef}
        value={value}
        onChange={(event) => onChange(event.target.value)}
        onKeyDown={handleKeyDown}
        placeholder={t("provider.searchNameUrlPlaceholder", {
          defaultValue: "Search name or URL...",
        })}
        aria-label={t("provider.searchAriaLabel")}
        className="h-8 rounded-lg border-transparent bg-muted/50 pl-8 pr-8 shadow-none focus:ring-1"
      />
      {value && (
        <Button
          type="button"
          variant="ghost"
          size="icon"
          onClick={handleClear}
          aria-label={t("provider.clearSearch", {
            defaultValue: "Clear search",
          })}
          className="absolute right-1 top-1/2 h-6 w-6 -translate-y-1/2 rounded-md text-muted-foreground hover:text-foreground"
        >
          <X className="w-3.5 h-3.5" />
        </Button>
      )}
    </div>
  );
});
