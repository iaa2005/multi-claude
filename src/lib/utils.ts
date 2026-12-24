import { clsx, type ClassValue } from "clsx";
import { extendTailwindMerge } from "tailwind-merge";

// Tell tailwind-merge which font sizes / radii / shadows are newly added in
// tailwind.config.cjs: otherwise text-body would be treated as a color and
// override text-fg-1 and vice versa.
const twMerge = extendTailwindMerge({
  extend: {
    theme: {
      text: [
        "badge",
        "caption",
        "body",
        "strong",
        "section",
        "title",
        "page",
        "metric",
      ],
      radius: ["control", "panel", "dialog"],
      shadow: ["v7-sm", "v7-md", "v7-lg"],
    },
  },
});

export function cn(...inputs: ClassValue[]) {
  return twMerge(clsx(inputs));
}
