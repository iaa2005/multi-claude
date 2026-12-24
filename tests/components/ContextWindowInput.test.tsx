import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { ContextWindowInput } from "@/components/providers/forms/ContextWindowInput";
import { normalizeClaudeStackModels } from "@/components/providers/forms/ClaudeStackModelsField";

function setup(props: { contextWindow?: number; oneM: boolean }) {
  const onChange = vi.fn();
  render(
    <ContextWindowInput {...props} onChange={onChange} aria-label="window" />,
  );
  return { onChange, input: screen.getByLabelText("window") };
}

describe("ContextWindowInput", () => {
  it("reports any window and keeps plain 1M as the old flag", () => {
    const { onChange, input } = setup({ oneM: false });
    fireEvent.change(input, { target: { value: "4M" } });
    expect(onChange).toHaveBeenLastCalledWith({
      contextWindow: 4_000_000,
      oneM: true,
    });
    fireEvent.change(input, { target: { value: "400K" } });
    expect(onChange).toHaveBeenLastCalledWith({
      contextWindow: 400_000,
      oneM: false,
    });
    fireEvent.change(input, { target: { value: "1M" } });
    expect(onChange).toHaveBeenLastCalledWith({
      contextWindow: undefined,
      oneM: true,
    });
    fireEvent.change(input, { target: { value: "" } });
    expect(onChange).toHaveBeenLastCalledWith({
      contextWindow: undefined,
      oneM: false,
    });
  });

  it("does not report invalid text and restores the saved value on blur", () => {
    const { onChange, input } = setup({ contextWindow: 4_000_000, oneM: true });
    expect(input).toHaveValue("4M");
    fireEvent.focus(input);
    fireEvent.change(input, { target: { value: "lots" } });
    expect(onChange).not.toHaveBeenCalled();
    expect(input).toHaveAttribute("aria-invalid", "true");
    fireEvent.blur(input);
    expect(input).toHaveValue("4M");
  });

  it("stores the window in the aggregation model list", () => {
    expect(
      normalizeClaudeStackModels([
        { model: "subq-savant", contextWindow: 4_000_000 },
        { model: "small[1M]", contextWindow: 400_000 },
        { model: "old", oneM: true },
      ]),
    ).toEqual([
      { model: "subq-savant", oneM: true, contextWindow: 4_000_000 },
      { model: "small", contextWindow: 400_000 },
      { model: "old", oneM: true },
    ]);
  });
});
