import { ProviderIcon } from "@/components/ProviderIcon";
import { isTileIcon } from "@/icons/extracted";
import { cn } from "@/lib/utils";
import { isCustomIcon } from "@/utils/customIcon";

// Size of a transparent logo in the 32px box: comparable visual weight to tile
// icons filling the whole box; any larger and a solid logo would touch the
// border
const GLYPH_SIZE = 22;

interface ProviderIconBoxProps {
  icon?: string;
  name: string;
  color?: string;
  /** Box background color, transparency etc. */
  className?: string;
  iconClassName?: string;
  fallbackClassName?: string;
}

/**
 * 32px rounded box for the provider icon. A transparent logo is shrunk and
 * centered in a bordered box; icons with their own solid background (shape:
 * "tile" in metadata) and user-uploaded icons fill the whole box and are
 * clipped to its rounded corners, otherwise it would look like "a small square
 * inside a box".
 */
export function ProviderIconBox({
  icon,
  name,
  color,
  className,
  iconClassName,
  fallbackClassName,
}: ProviderIconBoxProps) {
  // User-uploaded icons already had padding added for tile / transparent logo
  // at encoding time, so they uniformly fill the whole box
  const tile = isCustomIcon(icon) || isTileIcon(icon);
  return (
    <span
      aria-hidden="true"
      className={cn(
        "relative flex h-8 w-8 shrink-0 items-center justify-center overflow-hidden rounded-[8px]",
        tile
          ? // The stroke is drawn above the image: an icon with a white background on a white card still has an outline
            "after:pointer-events-none after:absolute after:inset-0 after:rounded-[inherit] after:ring-1 after:ring-inset after:ring-black/10 dark:after:ring-white/10"
          : "border border-border",
        className,
      )}
    >
      <ProviderIcon
        icon={icon}
        name={name}
        color={color}
        size={tile ? 32 : GLYPH_SIZE}
        className={cn(iconClassName, tile && "object-cover")}
        fallbackClassName={fallbackClassName}
      />
    </span>
  );
}
