/**
 * Provider icons uploaded by the user.
 *
 * Images are uniformly re-encoded here into 96×96 PNG and stored as a data URI
 * in `provider.icon`, syncing and copying along with the row data. The original
 * files (SVG, JPEG with EXIF, etc.) never go into the database:
 * SVG is only loaded through <img> (no script execution, no external
 * resources), then drawn onto a canvas and turned into pixels.
 * The backend `services/provider/icon.rs` validates again with the same prefix
 * and length limit.
 */

export const CUSTOM_ICON_PREFIX = "data:image/png;base64,";

/** Length limit of the whole data URI, matching the backend's `MAX_CUSTOM_ICON_LENGTH` */
export const MAX_CUSTOM_ICON_LENGTH = 64 * 1024;

/** Size limit of the uploaded file */
export const MAX_UPLOAD_BYTES = 2 * 1024 * 1024;

/** Width/height limit after decoding, stopping images that are tiny in bytes but declare huge dimensions from blowing up memory */
const MAX_SOURCE_DIMENSION = 4096;

/** Output size: the pixel count of a 32px icon box on a 3x screen */
const OUTPUT_SIZE = 96;

/**
 * The share of the output canvas a transparent logo occupies, matching the
 * ratio of a transparent logo (22px) in the 32px box in ProviderIconBox.
 * Custom icons are always rendered filling the whole box, with the padding
 * drawn straight into the pixels.
 */
const GLYPH_RATIO = 22 / 32;

const ACCEPTED_TYPES: Record<string, string> = {
  "image/png": "png",
  "image/jpeg": "jpeg",
  "image/webp": "webp",
  "image/svg+xml": "svg",
};

/** The accept for <input type="file"> */
export const CUSTOM_ICON_ACCEPT = Object.keys(ACCEPTED_TYPES).join(",");

export type CustomIconErrorCode =
  | "unsupported"
  | "tooLarge"
  | "decodeFailed"
  | "dimensions";

export class CustomIconError extends Error {
  constructor(public readonly code: CustomIconErrorCode) {
    super(code);
    this.name = "CustomIconError";
  }
}

/** Width/height limit, matching the backend's `MAX_CUSTOM_ICON_DIMENSION` */
const MAX_CUSTOM_ICON_DIMENSION = 256;

/** PNG signature + IHDR chunk length (fixed 13) + chunk type, 16 bytes in total */
const PNG_HEADER_PREFIX = "\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR";

/**
 * Whether it can be rendered as a custom icon.
 *
 * A safety net before rendering: SQL import, cloud sync and writes by old
 * versions can all bypass validation on save, so check here with the same
 * length limit, then read width and height from the PNG header to stop images
 * that are "small in bytes, huge in declared dimensions".
 * Invalid values are treated as no icon and show the first letter.
 */
export function isCustomIcon(icon?: string | null): icon is string {
  if (
    !icon ||
    !icon.startsWith(CUSTOM_ICON_PREFIX) ||
    icon.length > MAX_CUSTOM_ICON_LENGTH
  ) {
    return false;
  }
  // First 24 bytes of a PNG: signature 8 + IHDR chunk length 4 + type 4 + width
  // 4 + height 4, exactly 32 base64 characters
  let header: string;
  try {
    header = atob(
      icon.slice(CUSTOM_ICON_PREFIX.length, CUSTOM_ICON_PREFIX.length + 32),
    );
  } catch {
    return false;
  }
  // Browsers identify the image format by content, ignoring the type declared
  // in the data URI: content with the wrong signature (e.g. a disguised GIF) is
  // decoded in its real format, and then the width and height read from IHDR
  // below don't count
  if (header.length < 24 || !header.startsWith(PNG_HEADER_PREFIX)) return false;
  const readU32 = (offset: number) =>
    ((header.charCodeAt(offset) << 24) |
      (header.charCodeAt(offset + 1) << 16) |
      (header.charCodeAt(offset + 2) << 8) |
      header.charCodeAt(offset + 3)) >>>
    0;
  const width = readU32(16);
  const height = readU32(20);
  return (
    width > 0 &&
    height > 0 &&
    width <= MAX_CUSTOM_ICON_DIMENSION &&
    height <= MAX_CUSTOM_ICON_DIMENSION
  );
}

/** Fill in MIME by extension: on some systems file.type is empty when selecting SVG */
function resolveMimeType(file: File): string | undefined {
  if (file.type && ACCEPTED_TYPES[file.type]) return file.type;
  const ext = file.name.split(".").pop()?.toLowerCase();
  switch (ext) {
    case "png":
      return "image/png";
    case "jpg":
    case "jpeg":
      return "image/jpeg";
    case "webp":
      return "image/webp";
    case "svg":
      return "image/svg+xml";
    default:
      return undefined;
  }
}

function readAsDataUrl(file: File, mimeType: string): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => {
      const result = String(reader.result ?? "");
      // Rewrite the prefix with the verified MIME, don't trust the file.type
      // given by the browser
      const comma = result.indexOf(",");
      if (comma < 0) {
        reject(new CustomIconError("decodeFailed"));
        return;
      }
      resolve(`data:${mimeType};base64,${result.slice(comma + 1)}`);
    };
    reader.onerror = () => reject(new CustomIconError("decodeFailed"));
    reader.readAsDataURL(file);
  });
}

function loadImage(src: string): Promise<HTMLImageElement> {
  return new Promise((resolve, reject) => {
    const img = new Image();
    img.decoding = "async";
    img.onload = () => resolve(img);
    img.onerror = () => reject(new CustomIconError("decodeFailed"));
    // CSP img-src allows data: but not blob:, so go through a data URI
    img.src = src;
  });
}

function createCanvas(size: number): CanvasRenderingContext2D {
  const canvas = document.createElement("canvas");
  canvas.width = size;
  canvas.height = size;
  const ctx = canvas.getContext("2d");
  if (!ctx) throw new CustomIconError("decodeFailed");
  ctx.imageSmoothingEnabled = true;
  ctx.imageSmoothingQuality = "high";
  return ctx;
}

/** All four corners opaque and close to square: treat as a tile icon with its own background and fill the whole box */
function looksLikeTile(img: HTMLImageElement, w: number, h: number): boolean {
  const aspect = w / h;
  if (aspect < 0.9 || aspect > 1.1) return false;
  const probe = createCanvas(OUTPUT_SIZE);
  probe.drawImage(img, 0, 0, OUTPUT_SIZE, OUTPUT_SIZE);
  const last = OUTPUT_SIZE - 2;
  return [
    [1, 1],
    [last, 1],
    [1, last],
    [last, last],
  ].every(([x, y]) => probe.getImageData(x, y, 1, 1).data[3] >= 250);
}

/**
 * Convert the image the user picked into a PNG data URI that can be stored in
 * `provider.icon`.
 * Throws {@link CustomIconError} on failure, and the caller shows a message by
 * code.
 */
export async function normalizeIconFile(file: File): Promise<string> {
  const mimeType = resolveMimeType(file);
  if (!mimeType) throw new CustomIconError("unsupported");
  if (file.size > MAX_UPLOAD_BYTES) throw new CustomIconError("tooLarge");

  return rasterize(await readAsDataUrl(file, mimeType));
}

/** Icons downloaded by the backend are at most 256 KB; leave a little headroom for the prefix after base64 */
const MAX_DOWNLOADED_DATA_URI_LENGTH = Math.ceil((256 * 1024 * 4) / 3) + 64;

/**
 * Convert the image downloaded from a deep link `iconUrl` (a data URI whose
 * type the backend `fetch_deeplink_icon` verified) into a PNG data URI that can
 * be stored in `provider.icon`, with the same flow as uploading.
 */
export async function normalizeIconDataUri(dataUri: string): Promise<string> {
  const accepted = Object.keys(ACCEPTED_TYPES).some((type) =>
    dataUri.startsWith(`data:${type};base64,`),
  );
  if (!accepted) throw new CustomIconError("unsupported");
  if (dataUri.length > MAX_DOWNLOADED_DATA_URI_LENGTH) {
    throw new CustomIconError("tooLarge");
  }
  return rasterize(dataUri);
}

/** Load the image and draw it into a 96×96 PNG data URI */
async function rasterize(src: string): Promise<string> {
  const img = await loadImage(src);

  // SVG without width and height may report 0; treat it as square
  const width = img.naturalWidth || OUTPUT_SIZE;
  const height = img.naturalHeight || OUTPUT_SIZE;
  if (width > MAX_SOURCE_DIMENSION || height > MAX_SOURCE_DIMENSION) {
    throw new CustomIconError("dimensions");
  }

  const ctx = createCanvas(OUTPUT_SIZE);
  try {
    if (looksLikeTile(img, width, height)) {
      // Crop to a centered square and fill
      const side = Math.min(width, height);
      ctx.drawImage(
        img,
        (width - side) / 2,
        (height - side) / 2,
        side,
        side,
        0,
        0,
        OUTPUT_SIZE,
        OUTPUT_SIZE,
      );
    } else {
      // Scale proportionally into the middle logo area, transparent around
      const box = OUTPUT_SIZE * GLYPH_RATIO;
      const scale = box / Math.max(width, height);
      const w = width * scale;
      const h = height * scale;
      ctx.drawImage(img, (OUTPUT_SIZE - w) / 2, (OUTPUT_SIZE - h) / 2, w, h);
    }
    const dataUri = ctx.canvas.toDataURL("image/png");
    if (!isCustomIcon(dataUri)) {
      throw new CustomIconError("decodeFailed");
    }
    return dataUri;
  } catch (error) {
    if (error instanceof CustomIconError) throw error;
    // After WebKit draws some SVGs the canvas is marked unreadable and
    // toDataURL throws SecurityError
    throw new CustomIconError("decodeFailed");
  }
}
