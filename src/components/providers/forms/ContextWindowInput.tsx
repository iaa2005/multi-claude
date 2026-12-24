import { useEffect, useId, useState } from "react";
import { Input } from "@/components/ui/input";
import {
  ONE_M_WINDOW,
  formatContextWindow,
  parseContextWindow,
} from "@/lib/contextWindow";

const PRESETS = ["200K", "256K", "400K", "1M", "2M", "4M"];

export interface ContextWindowValue {
  /** The exact window. Absent when unset, or when it is exactly 1M (expressed by `oneM` alone, which older versions understand too). */
  contextWindow?: number;
  /** At least 1M. */
  oneM: boolean;
}

interface ContextWindowInputProps extends ContextWindowValue {
  onChange: (value: ContextWindowValue) => void;
  "aria-label": string;
  placeholder?: string;
  id?: string;
}

/** A model's context window: `4M`, `256K` or a token count; empty means undeclared. Invalid text is reverted when the input loses focus. */
export function ContextWindowInput({
  contextWindow,
  oneM,
  onChange,
  ...inputProps
}: ContextWindowInputProps) {
  const listId = useId();
  const saved = contextWindow
    ? formatContextWindow(contextWindow)
    : oneM
      ? "1M"
      : "";
  const [text, setText] = useState(saved);
  const [focused, setFocused] = useState(false);

  useEffect(() => {
    if (!focused) setText(saved);
  }, [focused, saved]);

  const invalid = text.trim() !== "" && parseContextWindow(text) === null;

  const handleChange = (next: string) => {
    setText(next);
    if (next.trim() === "") {
      onChange({ contextWindow: undefined, oneM: false });
      return;
    }
    const tokens = parseContextWindow(next);
    if (tokens === null) return;
    onChange({
      contextWindow: tokens === ONE_M_WINDOW ? undefined : tokens,
      oneM: tokens >= ONE_M_WINDOW,
    });
  };

  return (
    <>
      <Input
        {...inputProps}
        value={text}
        list={listId}
        autoComplete="off"
        aria-invalid={invalid}
        className={invalid ? "border-destructive" : undefined}
        onFocus={() => setFocused(true)}
        onBlur={() => setFocused(false)}
        onChange={(event) => handleChange(event.target.value)}
      />
      <datalist id={listId}>
        {PRESETS.map((preset) => (
          <option key={preset} value={preset} />
        ))}
      </datalist>
    </>
  );
}
