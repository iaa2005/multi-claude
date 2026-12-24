import { useSettingsQuery } from "@/lib/query/queries";
import type { QuotaDisplay } from "./quotaRules";

/** Whether "Quota display" in settings is set to remaining or used; remaining while settings haven't been read yet */
export function useQuotaDisplay(): QuotaDisplay {
  const { data } = useSettingsQuery();
  return data?.quotaDisplay === "used" ? "used" : "left";
}
