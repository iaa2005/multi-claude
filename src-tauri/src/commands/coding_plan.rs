use crate::services::subscription::SubscriptionQuota;

#[tauri::command]
pub async fn get_coding_plan_quota(
    base_url: String,
    api_key: String,
    // Volcengine Ark queries usage with control plane AK/SK signatures; other providers do not
    // pass these and keep using api_key.
    access_key_id: Option<String>,
    secret_access_key: Option<String>,
    // Zhipu team plan (zhipu_team) is routed by an explicit identifier (its base_url is the same
    // as the personal plan, so it cannot be distinguished).
    coding_plan_provider: Option<String>,
    team_organization_id: Option<String>,
    team_project_id: Option<String>,
) -> Result<SubscriptionQuota, String> {
    crate::services::coding_plan::get_coding_plan_quota(
        &base_url,
        &api_key,
        access_key_id.as_deref(),
        secret_access_key.as_deref(),
        coding_plan_provider.as_deref(),
        team_organization_id.as_deref(),
        team_project_id.as_deref(),
    )
    .await
}
