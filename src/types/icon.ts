export interface IconMetadata {
  name: string; // Icon name (lowercase, e.g. "openai")
  displayName: string; // Display name (e.g. "OpenAI")
  category: string; // Category (e.g. "ai-provider", "cloud", "tool")
  keywords: string[]; // Search keywords
  defaultColor?: string; // Default color
  // "tile": the icon comes with a solid background (square / rounded square /
  // circle / white), fills the icon box, and is not shrunk and centered like a
  // transparent logo, otherwise it becomes "a small square inside a box"
  shape?: "tile";
}

export interface IconPreset {
  [key: string]: IconMetadata;
}
