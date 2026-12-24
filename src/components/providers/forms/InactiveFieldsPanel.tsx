import { toast } from "@/lib/toast";
import type { ProviderEditorInactiveField } from "@/lib/api/providers";

/** What clicking a field does: add it to the editor above, or copy its value (TOML that can be copied as is). */
export type InactiveFieldAction =
  | {
      kind: "add";
      title: string;
      onAdd: (field: ProviderEditorInactiveField) => void;
    }
  | { kind: "copy"; copiedText: string };

interface InactiveFieldsPanelProps {
  fields: ProviderEditorInactiveField[];
  /** The note above the panel (already translated). */
  hint: string;
  action: InactiveFieldAction;
}

/** Fields saved in the provider row that don't take effect with switching. */
export function InactiveFieldsPanel({
  fields,
  hint,
  action,
}: InactiveFieldsPanelProps) {
  if (fields.length === 0) return null;
  return (
    <div className="rounded-md border border-border bg-subtle p-3 space-y-2">
      <p className="text-xs text-fg-2">{hint}</p>
      <div className="flex flex-wrap gap-2">
        {fields.map((field) => {
          const name = field.path.join(".");
          return (
            <button
              key={name}
              type="button"
              title={action.kind === "add" ? action.title : String(field.value)}
              onClick={() => {
                if (action.kind === "add") {
                  action.onAdd(field);
                  return;
                }
                void navigator.clipboard
                  ?.writeText(String(field.value))
                  .then(() => toast.success(action.copiedText));
              }}
              className="rounded border border-border px-2 py-0.5 font-mono text-xs text-fg-1 hover:bg-subtle"
            >
              {action.kind === "add" ? `+ ${name}` : name}
            </button>
          );
        })}
      </div>
    </div>
  );
}
