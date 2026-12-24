import { describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen } from "@testing-library/react";
import { CustomIconNameDialog } from "@/components/CustomIconNameDialog";
import { pngDataUri } from "../fixtures/customIcon";

describe("CustomIconNameDialog", () => {
  // The picker is rendered inside the provider form: the naming box's submit
  // event bubbles along the React component tree through the Portal, and if not
  // stopped it would submit the outer form too, saving the provider early
  it("does not submit the provider form it is rendered inside", () => {
    const onOuterSubmit = vi.fn((e: React.FormEvent) => e.preventDefault());
    const onConfirm = vi.fn();
    render(
      <form onSubmit={onOuterSubmit}>
        <CustomIconNameDialog
          icon={pngDataUri(96, 96)}
          initialName="Relay"
          title="title"
          confirmText="confirm"
          onConfirm={onConfirm}
          onCancel={() => {}}
        />
      </form>,
    );

    fireEvent.click(screen.getByText("confirm"));
    expect(onConfirm).toHaveBeenCalledWith("Relay");
    expect(onOuterSubmit).not.toHaveBeenCalled();
  });
});
