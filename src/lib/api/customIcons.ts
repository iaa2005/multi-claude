import { invoke } from "@tauri-apps/api/core";

/** One item in "我的图标" (My icons); `data` has the same format as a custom icon in a provider's `icon` */
export interface CustomIconEntry {
  id: string;
  name: string;
  data: string;
  createdAt: number;
}

export interface AddCustomIconResult {
  icon: CustomIconEntry;
  /** The same image is already in the library: the original entry is returned, and its name is unchanged */
  existed: boolean;
}

export const customIconsApi = {
  async list(): Promise<CustomIconEntry[]> {
    return await invoke("get_custom_icons");
  },

  async add(name: string, data: string): Promise<AddCustomIconResult> {
    return await invoke("add_custom_icon", { name, data });
  },

  async rename(id: string, name: string): Promise<CustomIconEntry> {
    return await invoke("rename_custom_icon", { id, name });
  },

  async remove(id: string): Promise<void> {
    await invoke("delete_custom_icon", { id });
  },
};
