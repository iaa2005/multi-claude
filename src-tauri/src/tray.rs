//! Tray menu (v7)
//!
//! Structure: problem area (only when something is wrong) → feedback row (an operation just done
//! in the tray that only takes effect after a restart) → Open MultiClaude → submenus of switching
//! apps (Claude Code, Claude Desktop, Codex, Gemini CLI, Grok Build; those hidden on the "应用"
//! (Apps) page are not listed) → lightweight mode → open the official website / quit MultiClaude.
//! Additive apps (OpenCode / OpenClaw / Hermes / Pi / MiniMax Code) do not appear in the tray; the
//! tray does not switch modes or start/stop the routing service.
//!
//! Three layers: `collect_*` reads a snapshot from the database and device state,
//! `build_menu_model` turns the snapshot into a pure-data menu model (unit tests cover this
//! layer), and `attach_*` hangs the model on Tauri's native menu.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use once_cell::sync::Lazy;
use serde::Serialize;
use tauri::image::Image;
use tauri::menu::{
    CheckMenuItem, Menu, MenuBuilder, MenuItem, MenuItemKind, Submenu, SubmenuBuilder,
};
use tauri::{Emitter, Manager};
use tauri_plugin_opener::OpenerExt;

use crate::app_config::AppType;
use crate::error::AppError;
use crate::provider::Provider;
use crate::services::usage_cache::UsageCache;
use crate::store::AppState;

const TEMPLATE_TYPE_OFFICIAL_SUBSCRIPTION: &str = "official_subscription";
/// Unit of the Copilot usage result (`COPILOT_UNIT_PREMIUM` of `commands::provider`): number of
/// premium requests.
const COPILOT_UNIT_PREMIUM: &str = "requests";

pub const TRAY_ID: &str = "cc-switch";

/// Apps that appear in the tray, in the same order as the sidebar. Additive apps have no "current
/// provider" and do not appear in the tray.
pub const TRAY_APPS: [AppType; 6] = [
    AppType::Claude,
    AppType::ClaudeDesktop,
    AppType::ClaudeScience,
    AppType::Codex,
    AppType::Gemini,
    AppType::GrokBuild,
];

/// App full name (product name, not translated). The full name is used to tell Claude Code and
/// Claude Desktop apart.
fn app_display_name(app: &AppType) -> &'static str {
    match app {
        AppType::Claude => "Claude Code",
        AppType::ClaudeDesktop => "Claude Desktop",
        AppType::ClaudeScience => "Claude Science",
        AppType::Codex => "Codex",
        AppType::Gemini => "Gemini CLI",
        AppType::GrokBuild => "Grok Build",
        AppType::OpenCode => "OpenCode",
        AppType::OpenClaw => "OpenClaw",
        AppType::Hermes => "Hermes",
        AppType::Pi => "Pi",
        AppType::Mcode => "MiniMax Code",
    }
}

/// Maximum rows in the problem area; beyond that write "还有 N 个问题" (N more problems).
const MAX_PROBLEM_ROWS: usize = 2;
/// Native menus don't truncate by themselves, and a too-long name would widen the whole menu.
const MAX_NAME_CHARS: usize = 32;
/// Maximum characters of the switch failure reason in the problem area.
const MAX_REASON_CHARS: usize = 60;
/// Remaining quota below this percentage counts as "running low" (consistent with the frontend
/// `quotaRules.WARN_BELOW_PERCENT`).
const WARN_BELOW_PERCENT: f64 = 20.0;

/// Submenu handles of each app row; on quota updates the titles are changed in place instead of
/// rebuilding the whole menu (a full rebuild closes the menu currently open on macOS).
/// `create_tray_menu` overwrites the whole table on every rebuild.
static TRAY_SECTION_SUBMENUS: Lazy<Mutex<HashMap<AppType, Submenu<tauri::Wry>>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

// ─── Texts ────────────────────────────────────────────────────────────────────

/// Tray menu texts (four languages). Tray texts do not go through the frontend's i18n JSON; for
/// words with the same meaning as in the UI, copy the frontend translations.
///
/// Template placeholders: `{app}` `{name}` `{port}` `{mode}` `{reason}` `{count}` `{value}`
/// `{when}`; tier names use `{label}`, and Chinese templates use `{labelSp}` (a space is added
/// automatically when the tier name ends with a letter or digit).
#[derive(Clone, Copy)]
pub struct TrayTexts {
    pub show_main: &'static str,
    pub open_website: &'static str,
    pub lightweight_mode: &'static str,
    pub quit: &'static str,
    /// "退出" (Quit) when some app is using the routing service: states the consequence (the client
    /// is pointed back to direct, the routing service stops, and it is reconnected automatically
    /// on the next open).
    pub quit_stops_routing: &'static str,
    pub projects_label: &'static str,
    pub no_project_label: &'static str,
    pub header_direct: &'static str,
    pub header_route: &'static str,
    pub header_failover: &'static str,
    pub header_stack: &'static str,
    /// Aggregation submenu title, naming the default provider: `{name}`
    pub header_stack_default: &'static str,
    pub failover_note: &'static str,
    pub mode_route: &'static str,
    pub mode_stack: &'static str,
    pub mode_mapping: &'static str,
    pub needs_routing_suffix: &'static str,
    pub official_blocked_suffix: &'static str,
    pub mapping_suffix: &'static str,
    pub open_app_page: &'static str,
    pub add_provider: &'static str,
    pub almost_out: &'static str,
    pub needs_attention: &'static str,
    pub problem_service_down: &'static str,
    pub problem_attach_failed: &'static str,
    pub problem_switch_failed: &'static str,
    pub problem_more: &'static str,
    pub desktop_unavailable: &'static str,
    /// Tooltip of the tray icon when something is wrong: `{problem}` is the first entry of the
    /// problem area
    pub tooltip_problem: &'static str,
    /// Feedback row (grey text): direct switch / Claude Desktop switch, `{app}` `{name}`
    pub feedback_switched: &'static str,
    /// Feedback row: aggregation default changed
    pub feedback_stack_default: &'static str,
    /// Feedback row: project applied
    pub feedback_profile: &'static str,
    pub tier_five_hour: &'static str,
    pub tier_weekly: &'static str,
    pub tier_fable: &'static str,
    pub tier_monthly: &'static str,
    pub tier_thirty_day: &'static str,
    pub tier_credits: &'static str,
    pub tier_gemini_pro: &'static str,
    pub tier_gemini_flash: &'static str,
    pub tier_gemini_flash_lite: &'static str,
    pub tier_premium: &'static str,
    pub tier_left: &'static str,
    pub tier_used: &'static str,
    pub tier_used_up: &'static str,
    pub balance: &'static str,
    pub balance_used_up: &'static str,
    pub plan_expired: &'static str,
    pub used_amount: &'static str,
    pub quota_failed: &'static str,
    pub quota_failed_login_expired: &'static str,
    pub quota_failed_token_refresh_pending: &'static str,
    pub reset_on_date: &'static str,
    pub reset_at_time: &'static str,
    /// chrono format string: reset date
    pub date_format: &'static str,
    /// Write the used percentage for per-tier quota ("used" was chosen for "额度显示" (quota display)
    /// in settings); not a text, passed along with the texts
    pub quota_used: bool,
}

/// Map the system locale identifier to a language code the tray supports.
///
/// Mirrors the decision order of the frontend `i18n/getInitialLanguage`, so that on first install
/// (`settings.language` not yet written) the tray language matches the UI language: Traditional
/// Chinese systems (zh-TW/HK/MO/Hant) → `zh-TW`, other zh → `zh`, Japanese → `ja`, Turkish → `tr`,
/// English → `en`, other languages fall back to `en`, and an empty locale falls back to `zh`
/// (consistent with the frontend default).
fn map_locale_to_tray_language(locale: &str) -> &'static str {
    let locale = locale.to_lowercase();
    if locale == "zh" {
        "zh"
    } else if locale.starts_with("zh-tw")
        || locale.starts_with("zh-hk")
        || locale.starts_with("zh-mo")
        || locale.starts_with("zh-hant")
    {
        "zh-TW"
    } else if locale.starts_with("zh") {
        "zh"
    } else if locale.starts_with("ja") {
        "ja"
    } else if locale.starts_with("tr") {
        "tr"
    } else if locale.is_empty() {
        "zh"
    } else {
        "en"
    }
}

/// Read the system locale and map it to a tray language code; fall back to `zh` when the locale
/// cannot be obtained.
fn detect_system_tray_language() -> &'static str {
    sys_locale::get_locale()
        .as_deref()
        .map(map_locale_to_tray_language)
        .unwrap_or("zh")
}

impl TrayTexts {
    pub fn from_language(language: &str) -> Self {
        match language {
            "en" => Self {
                show_main: "Open MultiClaude",
                open_website: "Open official website",
                lightweight_mode: "Lightweight mode",
                quit: "Quit MultiClaude",
                quit_stops_routing: "Quit MultiClaude (stops the routing service)",
                projects_label: "Projects",
                no_project_label: "No project",
                header_direct: "Direct",
                header_route: "Routing",
                header_failover: "Routing · Failover on",
                header_stack: "Aggregation · Default provider",
                header_stack_default: "Aggregation · Default: {name}",
                failover_note: "Picked from the queue automatically; change it on the app page",
                mode_route: "Routing",
                mode_stack: "Aggregation",
                mode_mapping: "Model mapping",
                needs_routing_suffix: " (needs routing)…",
                official_blocked_suffix: " (official plans don't go through routing)",
                mapping_suffix: " · Model mapping",
                open_app_page: "Open {app} page",
                add_provider: "Add provider…",
                almost_out: "almost out",
                needs_attention: "needs attention",
                problem_service_down: "The routing service isn't running (port {port})",
                problem_attach_failed:
                    "{app}: {mode} couldn't reconnect at startup; back to direct",
                problem_switch_failed: "{app} didn't switch: {reason}",
                problem_more: "{count} more issues — open MultiClaude to see them",
                desktop_unavailable:
                    "The routing service isn't running; {name} is unavailable for now",
                tooltip_problem: "MultiClaude · Needs attention: {problem}",
                feedback_switched: "{app} switched to {name}. Restart {app} to apply",
                feedback_stack_default:
                    "{app}'s default provider is now {name}. Restart {app} to apply",
                feedback_profile: "Applied project \u{201c}{name}\u{201d} to {app}",
                tier_five_hour: "5-hour",
                tier_weekly: "Weekly",
                tier_fable: "Fable",
                tier_monthly: "Monthly",
                tier_thirty_day: "30-day",
                tier_credits: "Credits",
                tier_gemini_pro: "Pro",
                tier_gemini_flash: "Flash",
                tier_gemini_flash_lite: "Flash Lite",
                tier_premium: "Premium",
                tier_left: "{label} {value}% left",
                tier_used: "{label} {value}% used",
                tier_used_up: "{label} used up",
                balance: "Balance {value}",
                balance_used_up: "Balance used up",
                plan_expired: "Plan expired",
                used_amount: "Used {value}",
                quota_failed: "Quota unavailable",
                quota_failed_login_expired: "Quota unavailable: sign-in expired",
                quota_failed_token_refresh_pending: "Quota unavailable: token refresh pending",
                reset_on_date: "{label} quota resets {when}",
                reset_at_time: "{label} quota resets at {when}",
                date_format: "%b %-d",
                quota_used: false,
            },
            // Russian: starts from English like Turkish, so a tray item added later
            // shows in English until it is translated.
            "ru" => {
                let mut texts = Self::from_language("en");
                texts.show_main = "Открыть MultiClaude";
                texts.open_website = "Открыть сайт";
                texts.lightweight_mode = "Облегчённый режим";
                texts.quit = "Выйти из MultiClaude";
                texts.quit_stops_routing = "Выйти из MultiClaude (служба маршрутизации остановится)";
                texts.projects_label = "Проекты";
                texts.no_project_label = "Без проекта";
                texts.header_direct = "Напрямую";
                texts.header_route = "Маршрутизация";
                texts.header_failover = "Маршрутизация · Резервирование включено";
                texts.header_stack = "Агрегация · Провайдер по умолчанию";
                texts.header_stack_default = "Агрегация · По умолчанию: {name}";
                texts.failover_note = "Выбирается из очереди автоматически; изменить можно на странице приложения";
                texts.mode_route = "Маршрутизация";
                texts.mode_stack = "Агрегация";
                texts.mode_mapping = "Сопоставление моделей";
                texts.needs_routing_suffix = " (нужна маршрутизация)…";
                texts.official_blocked_suffix = " (официальные подписки не работают через маршрутизацию)";
                texts.mapping_suffix = " · Сопоставление моделей";
                texts.open_app_page = "Открыть страницу {app}";
                texts.add_provider = "Добавить провайдера…";
                texts.almost_out = "почти исчерпано";
                texts.needs_attention = "требует внимания";
                texts.problem_service_down = "Служба маршрутизации не запущена (порт {port})";
                texts.problem_attach_failed = "{app}: не удалось снова подключить {mode} при запуске; включён прямой режим";
                texts.problem_switch_failed = "{app} не удалось переключить: {reason}";
                texts.problem_more = "Ещё проблем: {count} — откройте MultiClaude, чтобы посмотреть";
                texts.desktop_unavailable = "Служба маршрутизации не запущена; {name} сейчас недоступен";
                texts.tooltip_problem = "MultiClaude · Требует внимания: {problem}";
                texts.feedback_switched = "{app} переключён на {name}. Перезапустите {app}, чтобы применить";
                texts.feedback_stack_default = "Провайдер по умолчанию для {app} теперь {name}. Перезапустите {app}, чтобы применить";
                texts.feedback_profile = "Проект {name} применён к {app}";
                texts.tier_five_hour = "5 часов";
                texts.tier_weekly = "Неделя";
                texts.tier_monthly = "Месяц";
                texts.tier_thirty_day = "30 дней";
                texts.tier_credits = "Кредиты";
                texts.tier_left = "{label}: осталось {value}%";
                texts.tier_used = "{label}: использовано {value}%";
                texts.tier_used_up = "{label}: исчерпано";
                texts.balance = "Баланс {value}";
                texts.balance_used_up = "Баланс исчерпан";
                texts.plan_expired = "Срок тарифа истёк";
                texts.used_amount = "Использовано: {value}";
                texts.quota_failed = "Не удалось получить квоту";
                texts.quota_failed_login_expired = "Не удалось получить квоту: вход истёк";
                texts.quota_failed_token_refresh_pending = "Не удалось получить квоту: ждём обновления токена";
                texts.reset_on_date = "Квота {label} сбросится {when}";
                texts.reset_at_time = "Квота {label} сбросится в {when}";
                texts.date_format = "%d.%m";
                texts
            }
            // Turkish is a community translation: start from English and override the translated
            // items, so tray items added later show English until someone translates them,
            // instead of requiring every commit that changes the tray to add Turkish.
            "tr" => {
                let mut texts = Self::from_language("en");
                texts.show_main = "MultiClaude'ı aç";
                texts.open_website = "Resmî web sitesini aç";
                texts.lightweight_mode = "Hafif mod";
                texts.quit = "MultiClaude'dan çık";
                texts.quit_stops_routing = "MultiClaude'dan çık (yönlendirme hizmeti durur)";
                texts.projects_label = "Projeler";
                texts.no_project_label = "Proje yok";
                texts.header_direct = "Doğrudan";
                texts.header_route = "Yönlendirme";
                texts.header_failover = "Yönlendirme · Yedek sağlayıcıya geçiş açık";
                texts.header_stack = "Birleştirme · Varsayılan sağlayıcı";
                texts.header_stack_default = "Birleştirme · Varsayılan: {name}";
                texts.failover_note = "Kuyruktan otomatik seçilir; uygulama sayfasından değiştirebilirsiniz";
                texts.mode_route = "Yönlendirme";
                texts.mode_stack = "Birleştirme";
                texts.mode_mapping = "Model eşleme";
                texts.needs_routing_suffix = " (yönlendirme gerekir)…";
                texts.official_blocked_suffix = " (resmî abonelikler yönlendirmeyi kullanmaz)";
                texts.mapping_suffix = " · Model eşleme";
                texts.open_app_page = "{app} sayfasını aç";
                texts.add_provider = "Sağlayıcı ekle…";
                texts.almost_out = "bitmek üzere";
                texts.needs_attention = "ilgilenilmesi gerekiyor";
                texts.problem_service_down = "Yönlendirme hizmeti çalışmıyor (port {port})";
                texts.problem_attach_failed = "{app}: {mode} başlangıçta yeniden bağlanamadı; doğrudan bağlantıya dönüldü";
                texts.problem_switch_failed = "{app} geçiş yapamadı: {reason}";
                texts.problem_more = "{count} sorun daha var — görmek için MultiClaude'ı açın";
                texts.desktop_unavailable = "Yönlendirme hizmeti çalışmıyor; {name} şu anda kullanılamıyor";
                texts.tooltip_problem = "MultiClaude · İlgilenilmesi gerekiyor: {problem}";
                texts.feedback_switched = "{app}, {name} sağlayıcısına geçti. Uygulamak için {app} uygulamasını yeniden başlatın";
                texts.feedback_stack_default = "{app} için varsayılan sağlayıcı artık {name}. Uygulamak için {app} uygulamasını yeniden başlatın";
                texts.feedback_profile = "{name} projesi {app} uygulamasına uygulandı";
                texts.tier_five_hour = "5 saatlik";
                texts.tier_weekly = "Haftalık";
                texts.tier_fable = "Fable";
                texts.tier_monthly = "Aylık";
                texts.tier_thirty_day = "30 günlük";
                texts.tier_credits = "Krediler";
                texts.tier_gemini_pro = "Pro";
                texts.tier_gemini_flash = "Flash";
                texts.tier_gemini_flash_lite = "Flash Lite";
                texts.tier_premium = "Premium";
                texts.tier_left = "{label} %{value} kaldı";
                texts.tier_used = "{label} %{value} kullanıldı";
                texts.tier_used_up = "{label} tükendi";
                texts.balance = "Bakiye {value}";
                texts.balance_used_up = "Bakiye tükendi";
                texts.plan_expired = "Planın süresi doldu";
                texts.used_amount = "Kullanılan: {value}";
                texts.quota_failed = "Kota bilgisi alınamıyor";
                texts.quota_failed_login_expired = "Kota bilgisi alınamıyor: oturumun süresi doldu";
                texts.quota_failed_token_refresh_pending = "Kota bilgisi alınamıyor: token yenilenmesi bekleniyor";
                texts.reset_on_date = "{label} kotası {when} tarihinde sıfırlanır";
                texts.reset_at_time = "{label} kotası {when} saatinde sıfırlanır";
                texts.date_format = "%d.%m";
                texts
            }
            "ja" => Self {
                show_main: "MultiClaude を開く",
                open_website: "公式サイトを開く",
                lightweight_mode: "軽量モード",
                quit: "MultiClaude を終了",
                quit_stops_routing: "MultiClaude を終了（ルーティングサービスが停止します）",
                projects_label: "プロジェクト",
                no_project_label: "プロジェクトを使用しない",
                header_direct: "直接接続",
                header_route: "ルーティング",
                header_failover: "ルーティング · フェイルオーバー有効",
                header_stack: "集約 · デフォルトのプロバイダー",
                header_stack_default: "集約 · デフォルト：{name}",
                failover_note: "キューの順に自動で選ばれます（変更はアプリのページで）",
                mode_route: "ルーティング",
                mode_stack: "集約",
                mode_mapping: "モデルマッピング",
                needs_routing_suffix: "（ルーティングが必要）…",
                official_blocked_suffix: "（公式サブスクリプションはルーティングを通りません）",
                mapping_suffix: " · モデルマッピング",
                open_app_page: "{app} のページを開く",
                add_provider: "プロバイダーを追加…",
                almost_out: "残りわずか",
                needs_attention: "対応が必要",
                problem_service_down: "ルーティングサービスが動いていません（ポート {port}）",
                problem_attach_failed: "{app}：前回の{mode}に再接続できず、直接接続に戻りました",
                problem_switch_failed: "{app} を切り替えられませんでした：{reason}",
                problem_more:
                    "ほかに {count} 件の問題があります。MultiClaude を開いて確認してください",
                desktop_unavailable:
                    "ルーティングサービスが動いていないため、{name} は今使えません",
                tooltip_problem: "MultiClaude · 対応が必要：{problem}",
                feedback_switched:
                    "{app} を {name} に切り替えました。反映するには {app} を再起動してください",
                feedback_stack_default: "{app} のデフォルトのプロバイダーを {name} に変更しました。反映するには {app} を再起動してください",
                feedback_profile: "プロジェクト「{name}」を {app} に適用しました",
                tier_five_hour: "5時間",
                tier_weekly: "週間",
                tier_fable: "Fable",
                tier_monthly: "月間",
                tier_thirty_day: "30日間",
                tier_credits: "クレジット",
                tier_gemini_pro: "Pro",
                tier_gemini_flash: "Flash",
                tier_gemini_flash_lite: "Flash Lite",
                tier_premium: "プレミアム",
                tier_left: "{label} 残り {value}%",
                tier_used: "{label} 使用済み {value}%",
                tier_used_up: "{label} 使い切り",
                balance: "残高 {value}",
                balance_used_up: "残高なし",
                plan_expired: "プラン期限切れ",
                used_amount: "使用 {value}",
                quota_failed: "残量を取得できません",
                quota_failed_login_expired: "残量を取得できません：ログインの期限切れ",
                quota_failed_token_refresh_pending: "残量を取得できません：トークンの更新待ち",
                reset_on_date: "{label}の枠は {when} にリセット",
                reset_at_time: "{label}の枠は {when} にリセット",
                date_format: "%-m月%-d日",
                quota_used: false,
            },
            "zh-TW" => Self {
                show_main: "開啟 MultiClaude",
                open_website: "開啟官方網站",
                lightweight_mode: "輕量模式",
                quit: "退出 MultiClaude",
                quit_stops_routing: "退出 MultiClaude（路由服務會停止）",
                projects_label: "專案",
                no_project_label: "不使用專案",
                header_direct: "直連",
                header_route: "路由",
                header_failover: "路由 · 故障轉移開啟中",
                header_stack: "聚合 · 預設供應商",
                header_stack_default: "聚合 · 預設 {name}",
                failover_note: "依佇列自動選擇，要調整請到應用頁",
                mode_route: "路由",
                mode_stack: "聚合",
                mode_mapping: "模型映射",
                needs_routing_suffix: "（需要路由）…",
                official_blocked_suffix: "（官方訂閱不經過路由）",
                mapping_suffix: " · 模型映射",
                open_app_page: "開啟 {app} 頁面",
                add_provider: "新增供應商…",
                almost_out: "快用完",
                needs_attention: "需要處理",
                problem_service_down: "路由服務沒在執行（連接埠 {port}）",
                problem_attach_failed: "{app}：上次的{mode}沒能接上，已回到直連",
                problem_switch_failed: "{app} 沒切換成功：{reason}",
                problem_more: "還有 {count} 個問題，開啟 MultiClaude 查看",
                desktop_unavailable: "路由服務沒在執行，{name} 暫時無法使用",
                tooltip_problem: "MultiClaude · 需要處理：{problem}",
                feedback_switched: "{app} 已切換到 {name}，重新啟動 {app} 後生效",
                feedback_stack_default: "{app} 的預設供應商改為 {name}，重新啟動 {app} 後生效",
                feedback_profile: "已把專案「{name}」套用到 {app}",
                tier_five_hour: "5 小時",
                tier_weekly: "每週",
                tier_fable: "Fable",
                tier_monthly: "每月",
                tier_thirty_day: "30 天",
                tier_credits: "額度",
                tier_gemini_pro: "Pro",
                tier_gemini_flash: "Flash",
                tier_gemini_flash_lite: "Flash Lite",
                tier_premium: "進階請求",
                tier_left: "{labelSp}剩餘 {value}%",
                tier_used: "{labelSp}已用 {value}%",
                tier_used_up: "{labelSp}已用完",
                balance: "餘額 {value}",
                balance_used_up: "餘額已用完",
                plan_expired: "方案已過期",
                used_amount: "已使用 {value}",
                quota_failed: "額度沒查到",
                quota_failed_login_expired: "額度沒查到：登入已過期",
                quota_failed_token_refresh_pending: "額度沒查到：權杖待重新整理",
                reset_on_date: "{labelSp}額度 {when}重置",
                reset_at_time: "{labelSp}額度 {when} 重置",
                date_format: "%-m 月 %-d 日",
                quota_used: false,
            },
            _ => Self {
                show_main: "打开 MultiClaude",
                open_website: "打开官方网站",
                lightweight_mode: "轻量模式",
                quit: "退出 MultiClaude",
                quit_stops_routing: "退出 MultiClaude（路由服务会停止）",
                projects_label: "项目",
                no_project_label: "不使用项目",
                header_direct: "直连",
                header_route: "路由",
                header_failover: "路由 · 故障转移开启中",
                header_stack: "聚合 · 默认供应商",
                header_stack_default: "聚合 · 默认 {name}",
                failover_note: "按队列自动选择，要调整请到应用页",
                mode_route: "路由",
                mode_stack: "聚合",
                mode_mapping: "模型映射",
                needs_routing_suffix: "（需要路由）…",
                official_blocked_suffix: "（官方订阅不经过路由）",
                mapping_suffix: " · 模型映射",
                open_app_page: "打开 {app} 页面",
                add_provider: "添加供应商…",
                almost_out: "快用完",
                needs_attention: "需要处理",
                problem_service_down: "路由服务没在运行（端口 {port}）",
                problem_attach_failed: "{app}：上次的{mode}没能接上，已回到直连",
                problem_switch_failed: "{app} 没切换成功：{reason}",
                problem_more: "还有 {count} 个问题，打开 MultiClaude 查看",
                desktop_unavailable: "路由服务没在运行，{name} 暂时不可用",
                tooltip_problem: "MultiClaude · 需要处理：{problem}",
                feedback_switched: "{app} 已切换到 {name}，重启 {app} 后生效",
                feedback_stack_default: "{app} 的默认供应商改为 {name}，重启 {app} 后生效",
                feedback_profile: "已把项目「{name}」用到 {app}",
                tier_five_hour: "5 小时",
                tier_weekly: "每周",
                tier_fable: "Fable",
                tier_monthly: "每月",
                tier_thirty_day: "30 天",
                tier_credits: "额度",
                tier_gemini_pro: "Pro",
                tier_gemini_flash: "Flash",
                tier_gemini_flash_lite: "Flash Lite",
                tier_premium: "高级请求",
                tier_left: "{labelSp}剩余 {value}%",
                tier_used: "{labelSp}已用 {value}%",
                tier_used_up: "{labelSp}已用完",
                balance: "余额 {value}",
                balance_used_up: "余额已用完",
                plan_expired: "套餐已过期",
                used_amount: "已使用 {value}",
                quota_failed: "额度没查到",
                quota_failed_login_expired: "额度没查到：登录已过期",
                quota_failed_token_refresh_pending: "额度没查到：令牌待刷新",
                reset_on_date: "{labelSp}额度 {when}重置",
                reset_at_time: "{labelSp}额度 {when} 重置",
                date_format: "%-m 月 %-d 日",
                quota_used: false,
            },
        }
    }

    /// Pick texts by the language in settings; when no language has been set (first install), use
    /// the system locale instead of always Simplified Chinese.
    fn current() -> Self {
        let settings = crate::settings::get_settings();
        let language = match settings.language.as_deref() {
            Some(lang) => lang,
            None => detect_system_tray_language(),
        };
        Self {
            quota_used: settings.quota_shows_used(),
            ..Self::from_language(language)
        }
    }
}

/// Fill the template by placeholders.
fn fill(template: &str, values: &[(&str, &str)]) -> String {
    let mut text = template.to_string();
    for (key, value) in values {
        text = text.replace(&format!("{{{key}}}"), value);
    }
    text
}

/// In Chinese, when a tier name ends with a letter or digit ("Pro", "每周 Opus" (weekly Opus)),
/// separate it from the following "剩余" (remaining) with a space.
fn fill_label(template: &str, label: &str, extra: &[(&str, &str)]) -> String {
    let label_sp = if label.ends_with(|c: char| c.is_ascii_alphanumeric()) {
        format!("{label} ")
    } else {
        label.to_string()
    };
    let mut values = vec![("labelSp", label_sp.as_str()), ("label", label)];
    values.extend_from_slice(extra);
    fill(template, &values)
}

fn truncate_chars(text: &str, max: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

// ─── Quota texts (the same set as the provider cards: remaining or used according to settings,
// with an extra phrase only when running low / used up) ────────────

/// Tiers merged in the tray: the highest utilization among the aliases of the weekly limit, with
/// Fable listed separately; in the monthly window, the 30-day window of the Codex free plan also
/// counts (#3651).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TierGroup {
    FiveHour,
    Weekly,
    Fable,
    Monthly,
    Credits,
    GeminiPro,
    GeminiFlash,
    GeminiFlashLite,
    Premium,
}

const TIER_GROUPS: &[(TierGroup, &[&str])] = {
    use crate::services::subscription as s;
    &[
        (TierGroup::FiveHour, &[s::TIER_FIVE_HOUR]),
        (
            TierGroup::Weekly,
            &[
                s::TIER_WEEKLY_LIMIT,
                s::TIER_SEVEN_DAY,
                s::TIER_SEVEN_DAY_OPUS,
                s::TIER_SEVEN_DAY_SONNET,
            ],
        ),
        (TierGroup::Fable, &[s::TIER_SEVEN_DAY_FABLE]),
        (TierGroup::Monthly, &[s::TIER_MONTHLY, s::TIER_THIRTY_DAY]),
        (TierGroup::Credits, &[s::TIER_CREDITS]),
        (TierGroup::GeminiPro, &[s::TIER_GEMINI_PRO]),
        (TierGroup::GeminiFlash, &[s::TIER_GEMINI_FLASH]),
        (TierGroup::GeminiFlashLite, &[s::TIER_GEMINI_FLASH_LITE]),
        (TierGroup::Premium, &["premium"]),
    ]
};

fn tier_label(texts: &TrayTexts, group: TierGroup, tier_name: &str) -> &'static str {
    match group {
        TierGroup::FiveHour => texts.tier_five_hour,
        TierGroup::Weekly => texts.tier_weekly,
        TierGroup::Fable => texts.tier_fable,
        TierGroup::Monthly if tier_name == crate::services::subscription::TIER_THIRTY_DAY => {
            texts.tier_thirty_day
        }
        TierGroup::Monthly => texts.tier_monthly,
        TierGroup::Credits => texts.tier_credits,
        TierGroup::GeminiPro => texts.tier_gemini_pro,
        TierGroup::GeminiFlash => texts.tier_gemini_flash,
        TierGroup::GeminiFlashLite => texts.tier_gemini_flash_lite,
        TierGroup::Premium => texts.tier_premium,
    }
}

#[derive(Debug, Clone, PartialEq)]
struct QuotaLine {
    text: String,
    /// Remaining percentage; `INFINITY` when the balance has no total, negative when the plan has
    /// expired.
    left: f64,
    /// Tier name (used for the reset description; balances etc. have no tier name).
    label: Option<&'static str>,
    resets_at: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QuotaFailure {
    /// No more specific reason (the script result only has success / failure).
    Other,
    LoginExpired,
    /// The access token has expired and the refresh token is still there: the client will get a
    /// new one itself on its next run.
    TokenRefreshPending,
}

#[derive(Debug, Clone, PartialEq)]
enum QuotaView {
    Lines(Vec<QuotaLine>),
    Failed(QuotaFailure),
}

struct TierEntry<'a> {
    name: &'a str,
    utilization: f64,
    resets_at: Option<String>,
}

fn tier_line(
    texts: &TrayTexts,
    label: &'static str,
    utilization: f64,
    resets_at: Option<String>,
) -> QuotaLine {
    let left = (100.0 - utilization).round().max(0.0);
    let text = if left <= 0.0 {
        fill_label(texts.tier_used_up, label, &[])
    } else if texts.quota_used {
        let value = format!("{}", (100.0 - left) as i64);
        fill_label(texts.tier_used, label, &[("value", value.as_str())])
    } else {
        let value = format!("{}", left as i64);
        fill_label(texts.tier_left, label, &[("value", value.as_str())])
    };
    QuotaLine {
        text,
        left,
        label: Some(label),
        resets_at,
    }
}

/// Known tiers are merged by group into quota rows (the tier with the highest utilization in each
/// group).
fn grouped_tier_lines(texts: &TrayTexts, entries: &[TierEntry<'_>]) -> Vec<QuotaLine> {
    let mut lines = Vec::new();
    for &(group, names) in TIER_GROUPS {
        let worst = entries
            .iter()
            .filter(|entry| names.contains(&entry.name) && entry.utilization.is_finite())
            .max_by(|a, b| {
                a.utilization
                    .partial_cmp(&b.utilization)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
        if let Some(entry) = worst {
            lines.push(tier_line(
                texts,
                tier_label(texts, group, entry.name),
                entry.utilization,
                entry.resets_at.clone(),
            ));
        }
    }
    lines
}

fn is_known_tier(name: &str) -> bool {
    TIER_GROUPS.iter().any(|(_, names)| names.contains(&name))
}

fn format_subscription_quota(
    texts: &TrayTexts,
    quota: &crate::services::subscription::SubscriptionQuota,
) -> Option<QuotaView> {
    use crate::services::subscription::CredentialStatus;
    if !quota.success {
        // Say nothing when there are no credentials / the credentials can't be read (consistent
        // with the cards).
        return match quota.credential_status {
            CredentialStatus::NotFound | CredentialStatus::ParseError => None,
            CredentialStatus::Expired => Some(QuotaView::Failed(QuotaFailure::LoginExpired)),
            CredentialStatus::RefreshPending => {
                Some(QuotaView::Failed(QuotaFailure::TokenRefreshPending))
            }
            CredentialStatus::Valid => Some(QuotaView::Failed(QuotaFailure::Other)),
        };
    }
    let entries: Vec<TierEntry<'_>> = quota
        .tiers
        .iter()
        .map(|tier| TierEntry {
            name: tier.name.as_str(),
            utilization: tier.utilization,
            resets_at: tier.resets_at.clone(),
        })
        .collect();
    let lines = grouped_tier_lines(texts, &entries);
    (!lines.is_empty()).then_some(QuotaView::Lines(lines))
}

fn tier_pct(data: &crate::provider::UsageData) -> Option<f64> {
    match (data.used, data.total) {
        (Some(used), Some(total)) if total > 0.0 => Some(used / total * 100.0),
        _ => None,
    }
}

/// Reset time carried in `extra` of the script result: for Token Plan it is `resetsAt` in JSON;
/// for official subscriptions it is the raw time string.
fn resets_at_from_extra(extra: Option<&str>) -> Option<String> {
    let extra = extra?.trim();
    if extra.starts_with('{') {
        return serde_json::from_str::<serde_json::Value>(extra)
            .ok()?
            .get("resetsAt")?
            .as_str()
            .map(str::to_string);
    }
    chrono::DateTime::parse_from_rfc3339(extra)
        .ok()
        .map(|_| extra.to_string())
}

fn amount(value: f64, unit: Option<&str>) -> String {
    match unit.map(str::trim).filter(|unit| !unit.is_empty()) {
        Some(unit) => format!("{value:.2} {unit}"),
        None => format!("{value:.2}"),
    }
}

/// A script result with an unrecognized tier name (balance, Copilot, custom script), following the
/// card's `UsageFooter.planLine`.
fn plan_line(texts: &TrayTexts, data: &crate::provider::UsageData) -> Option<QuotaLine> {
    if data.is_valid == Some(false) {
        return Some(QuotaLine {
            text: texts.plan_expired.to_string(),
            left: -1.0,
            label: None,
            resets_at: None,
        });
    }
    let unit = data.unit.as_deref();
    let total = data.total.filter(|total| *total != -1.0);
    if unit == Some(COPILOT_UNIT_PREMIUM) {
        if let (Some(remaining), Some(total)) = (data.remaining, total) {
            if total > 0.0 {
                let utilization = (total - remaining) / total * 100.0;
                return Some(tier_line(texts, texts.tier_premium, utilization, None));
            }
        }
    }
    if let Some(remaining) = data.remaining {
        // Balances do not warn "running low"; only being used up counts (consistent with the
        // card's `quotaRules.balanceLine`)
        let left = if remaining <= 0.0 { 0.0 } else { f64::INFINITY };
        let text = if remaining <= 0.0 {
            texts.balance_used_up.to_string()
        } else {
            fill(texts.balance, &[("value", &amount(remaining, unit))])
        };
        return Some(QuotaLine {
            text,
            left,
            label: None,
            resets_at: None,
        });
    }
    data.used.map(|used| QuotaLine {
        text: fill(texts.used_amount, &[("value", &amount(used, unit))]),
        left: f64::INFINITY,
        label: None,
        resets_at: None,
    })
}

fn format_script_result(
    texts: &TrayTexts,
    result: &crate::provider::UsageResult,
) -> Option<QuotaView> {
    if !result.success {
        return Some(QuotaView::Failed(QuotaFailure::Other));
    }
    let data = result.data.as_ref()?;
    // The token_plan / official_subscription branches of commands::provider flatten each tier
    // into one UsageData (plan_name is the tier name), restored to tiers by tier name; the rest
    // (balance, Copilot, custom scripts) get one row each.
    let entries: Vec<TierEntry<'_>> = data
        .iter()
        .filter_map(|d| {
            let name = d.plan_name.as_deref()?;
            if !is_known_tier(name) {
                return None;
            }
            Some(TierEntry {
                name,
                utilization: tier_pct(d)?,
                resets_at: resets_at_from_extra(d.extra.as_deref()),
            })
        })
        .collect();
    let mut lines = grouped_tier_lines(texts, &entries);
    lines.extend(
        data.iter()
            .filter(|d| !d.plan_name.as_deref().is_some_and(is_known_tier))
            .filter_map(|d| plan_line(texts, d)),
    );
    (!lines.is_empty()).then_some(QuotaView::Lines(lines))
}

fn worst_left(lines: &[QuotaLine]) -> f64 {
    lines
        .iter()
        .map(|line| line.left)
        .fold(f64::INFINITY, f64::min)
}

/// Quota in the app row title: `(text, running low)`. Every tier is written (#8011: when only the
/// two tiers with the least remaining were kept, the 5-hour of the 5-hour / week / month tiers was
/// almost always squeezed out). When a query fails, the title has no quota and the reason is
/// written in the submenu.
fn quota_title(view: &QuotaView) -> Option<(String, bool)> {
    let QuotaView::Lines(lines) = view else {
        return None;
    };
    let text = lines
        .iter()
        .map(|line| line.text.as_str())
        .collect::<Vec<_>>()
        .join(" · ");
    let worst = worst_left(lines);
    // When used up, the quota itself reads "已用完" (used up), without adding "快用完" (running low).
    Some((text, worst > 0.0 && worst < WARN_BELOW_PERCENT))
}

/// Quota description row in the submenu: write the reason when nothing was fetched; when running
/// low / used up and the reset time is known, write when it resets.
fn quota_note(
    texts: &TrayTexts,
    view: &QuotaView,
    now: chrono::DateTime<chrono::Local>,
) -> Option<String> {
    let lines = match view {
        QuotaView::Failed(reason) => {
            return Some(
                match reason {
                    QuotaFailure::LoginExpired => texts.quota_failed_login_expired,
                    QuotaFailure::TokenRefreshPending => texts.quota_failed_token_refresh_pending,
                    QuotaFailure::Other => texts.quota_failed,
                }
                .to_string(),
            )
        }
        QuotaView::Lines(lines) => lines,
    };
    let worst = lines
        .iter()
        .filter(|line| line.left < WARN_BELOW_PERCENT)
        .min_by(|a, b| {
            a.left
                .partial_cmp(&b.left)
                .unwrap_or(std::cmp::Ordering::Equal)
        })?;
    let label = worst.label?;
    let resets = chrono::DateTime::parse_from_rfc3339(worst.resets_at.as_deref()?)
        .ok()?
        .with_timezone(&chrono::Local);
    if resets <= now {
        return None;
    }
    if resets.date_naive() == now.date_naive() {
        let when = resets.format("%H:%M").to_string();
        Some(fill_label(texts.reset_at_time, label, &[("when", &when)]))
    } else {
        let when = resets.format(texts.date_format).to_string();
        Some(fill_label(texts.reset_on_date, label, &[("when", &when)]))
    }
}

fn managed_codex_account_id(provider: &Provider) -> Option<String> {
    if crate::proxy::providers::is_codex_official_provider(provider) {
        return provider
            .meta
            .as_ref()
            .and_then(|meta| meta.managed_account_id_for("codex_oauth"))
            .map(|id| id.trim().to_string())
            .filter(|id| !id.is_empty());
    }
    None
}

fn provider_uses_official_subscription(provider: &Provider) -> bool {
    // Managed Codex uses the account-scoped path in tray_usage_source instead
    // of the CLI's app-wide subscription cache.
    if managed_codex_account_id(provider).is_some() {
        return false;
    }

    provider
        .meta
        .as_ref()
        .and_then(|m| m.usage_script.as_ref())
        .map(|script| {
            script.enabled
                && script.template_type.as_deref() == Some(TEMPLATE_TYPE_OFFICIAL_SUBSCRIPTION)
        })
        .unwrap_or(false)
}

#[derive(Debug, PartialEq, Eq)]
enum TrayUsageSource {
    ManagedCodex(String),
    /// The official subscription the client signed into itself: reads and writes the same
    /// app-level subscription cache as the provider cards.
    Subscription,
    Script,
}

/// Keep the tray's refresh and display paths on the same credentials and toggle.
fn tray_usage_source(app_type: &AppType, provider: &Provider) -> Option<TrayUsageSource> {
    if *app_type == AppType::Codex {
        if let Some(account_id) = managed_codex_account_id(provider) {
            // Match ProviderCard: managed accounts query by default until the
            // user explicitly disables usage, including older saved providers.
            let enabled = provider
                .meta
                .as_ref()
                .and_then(|meta| meta.usage_script.as_ref())
                .map(|script| script.enabled)
                .unwrap_or(true);
            return enabled.then_some(TrayUsageSource::ManagedCodex(account_id));
        }
    }
    // The quota of xAI OAuth belongs to the bound SuperGrok account, not the client login of the
    // app it is in, so it still goes through the script path.
    if provider_uses_official_subscription(provider) && !provider.is_xai_oauth() {
        return Some(TrayUsageSource::Subscription);
    }
    (provider.has_usage_script_enabled()
        && (provider.category.as_deref() != Some("official")
            || provider_uses_official_subscription(provider)))
    .then_some(TrayUsageSource::Script)
}

/// The quota of the provider in use. 🔴 #7267: managed Codex account cards are looked up by
/// account, and on a cache miss must **not** fall back to the app-level subscription cache or the
/// provider-level script cache.
fn usage_view(
    usage_cache: &UsageCache,
    texts: &TrayTexts,
    app_type: &AppType,
    provider: &Provider,
    provider_id: &str,
) -> Option<QuotaView> {
    // Whether the current script is enabled: when disabled/deleted, no longer reuse the old
    // UsageCache result, and invalidate it too, to prevent later rebuilds from hitting stale
    // data.
    let source = tray_usage_source(app_type, provider);
    if let Some(TrayUsageSource::ManagedCodex(account_id)) = &source {
        // No fallback: a missing account snapshot must not display another
        // account's quota from a provider cache or the CLI subscription cache.
        return usage_cache
            .with_codex_oauth(account_id, |quota| format_subscription_quota(texts, quota))
            .flatten();
    }
    if source == Some(TrayUsageSource::Subscription) {
        // Read-only subscription cache: what the cards fetch and what tray hover fetches are both
        // written here, so the two never disagree.
        return usage_cache
            .with_subscription(app_type, |quota| format_subscription_quota(texts, quota))
            .flatten();
    }
    // The one in use is not the client's own subscription: the app-level subscription cache was
    // left by another provider and cannot be reused.
    usage_cache.invalidate_subscription(app_type);
    if source.is_none() {
        usage_cache.invalidate_script(app_type, provider_id);
        return None;
    }
    // Script cache (Copilot/coding_plan/balance/custom script), accessed by borrowing to avoid
    // cloning the whole UsageResult.
    usage_cache
        .with_script(app_type, provider_id, |result| {
            format_script_result(texts, result)
        })
        .flatten()
}

// ─── "Needs routing" check (mirrors the frontend `providerNeedsRouting`)
// ──────────────────────────────

const MANAGED_OAUTH_PROVIDER_TYPES: &[&str] = &["github_copilot", "codex_oauth", "xai_oauth"];

/// Official account card (same as the frontend `isOfficialAccount`): Codex's early official cards
/// bound to managed accounts have no category and are recognized by identity.
fn is_official_account(app: &AppType, provider: &Provider) -> bool {
    provider.category.as_deref() == Some("official")
        || (*app == AppType::Codex && crate::proxy::providers::is_codex_official_provider(provider))
}

/// Official subscriptions don't go through routing (except Codex official cards): they cannot be
/// selected under routing / aggregation.
fn blocked_from_routing(app: &AppType, provider: &Provider) -> bool {
    is_official_account(app, provider)
        && !crate::services::provider::official_provider_supports_proxy_takeover(app, provider)
}

/// `wire_api` of the current provider in the Codex / Grok Build configuration; when the TOML can't
/// be read, fall back to the only assignment.
fn codex_wire_api(config_text: &str) -> Option<String> {
    if let Ok(doc) = config_text.parse::<toml::Value>() {
        if let Some(active) = doc.get("model_provider").and_then(|v| v.as_str()) {
            if let Some(wire_api) = doc
                .get("model_providers")
                .and_then(|providers| providers.get(active))
                .and_then(|provider| provider.get("wire_api"))
                .and_then(|v| v.as_str())
            {
                return Some(wire_api.to_string());
            }
        }
        return doc
            .get("wire_api")
            .and_then(|v| v.as_str())
            .map(str::to_string);
    }
    let mut found = config_text.lines().filter_map(|line| {
        let (key, value) = line.split_once('=')?;
        (key.trim() == "wire_api").then(|| {
            value
                .trim()
                .trim_matches(|c| c == '"' || c == '\'')
                .to_string()
        })
    });
    let first = found.next()?;
    found.next().is_none().then_some(first)
}

fn is_chat_or_anthropic_wire_api(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "chat"
            | "chat_completions"
            | "chat-completions"
            | "openai_chat"
            | "openai-chat"
            | "openai_chat_completions"
            | "anthropic"
            | "anthropic_messages"
            | "anthropic-messages"
            | "messages"
            | "claude"
    )
}

/// This provider can only be used in this app through the routing service (writing it directly
/// doesn't work either). The same rule as the frontend `providerNeedsRouting`
/// (`src/utils/providerCapabilities.ts`); changing one requires changing the other.
pub(crate) fn provider_needs_routing(app: &AppType, provider: &Provider) -> bool {
    if is_official_account(app, provider) {
        return false;
    }
    let meta = provider.meta.as_ref();
    let managed_oauth = meta
        .and_then(|meta| meta.provider_type.as_deref())
        .is_some_and(|kind| MANAGED_OAUTH_PROVIDER_TYPES.contains(&kind));
    let full_url = meta.and_then(|meta| meta.is_full_url) == Some(true);
    let api_format = meta
        .and_then(|meta| meta.api_format.as_deref())
        .filter(|fmt| !fmt.is_empty());
    match app {
        AppType::ClaudeDesktop => {
            managed_oauth
                || meta
                    .and_then(|meta| meta.claude_desktop_mode.as_ref())
                    .is_some_and(|mode| *mode == crate::provider::ClaudeDesktopMode::Proxy)
        }
        AppType::Claude => {
            managed_oauth || full_url || api_format.is_some_and(|f| f != "anthropic")
        }
        AppType::Codex | AppType::GrokBuild => {
            managed_oauth
                || full_url
                || matches!(api_format, Some("openai_chat" | "anthropic"))
                || provider
                    .settings_config
                    .get("config")
                    .and_then(|config| config.as_str())
                    .and_then(codex_wire_api)
                    .is_some_and(|wire_api| is_chat_or_anthropic_wire_api(&wire_api))
        }
        _ => false,
    }
}

// ─── Snapshot ────────────────────────────────────────────────────────────────────

/// What an app submenu looks like.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrayMode {
    Direct,
    Route,
    /// Routing + automatic failover: the submenu is read-only (#6022).
    Failover,
    Stack,
    /// Claude Desktop has no mode tab.
    Desktop,
}

#[derive(Debug, Clone, PartialEq)]
struct ProviderEntry {
    id: String,
    name: String,
    /// Distinguishing word appended after the name for duplicates (note or URL).
    hint: Option<String>,
    needs_routing: bool,
    official: bool,
    blocked_from_routing: bool,
}

#[derive(Debug, Clone, PartialEq)]
struct ProfileSection {
    scope: &'static str,
    /// (id, name)
    items: Vec<(String, String)>,
    current: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
struct AppSnapshot {
    app: AppType,
    mode: TrayMode,
    /// In the order of the provider page (sort_index → created_at → name).
    providers: Vec<ProviderEntry>,
    /// The provider in use (`provider_for(InUse)`).
    current_id: Option<String>,
    /// Failover queue (by priority).
    queue: Vec<String>,
    /// Aggregation member list.
    stack_members: Vec<String>,
    quota: Option<QuotaView>,
    /// The routing service should be running but isn't.
    service_down: bool,
    needs_attention: bool,
    profiles: Option<ProfileSection>,
}

impl AppSnapshot {
    fn current(&self) -> Option<&ProviderEntry> {
        let id = self.current_id.as_deref()?;
        self.providers.iter().find(|p| p.id == id)
    }

    /// This app now relies on the routing service: in routing / aggregation, or Desktop using a
    /// model mapping card.
    fn uses_service(&self) -> bool {
        match self.mode {
            TrayMode::Route | TrayMode::Failover | TrayMode::Stack => true,
            TrayMode::Desktop => self.current().is_some_and(|p| p.needs_routing),
            TrayMode::Direct => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum TrayProblem {
    /// The routing service is not running, but some app is using it.
    ServiceDown { port: u16 },
    /// Failed to set up routing / aggregation at startup and fell back to direct.
    AttachFailed { app: AppType, stack: bool },
    /// A switch in the tray did not succeed.
    SwitchFailed { app: AppType, reason: String },
}

/// Sort the provider list: sort_index → created_at → name
fn sort_providers(providers: &indexmap::IndexMap<String, Provider>) -> Vec<(&String, &Provider)> {
    let mut sorted: Vec<_> = providers.iter().collect();
    sorted.sort_by(|(_, a), (_, b)| {
        match (a.sort_index, b.sort_index) {
            (Some(idx_a), Some(idx_b)) => return idx_a.cmp(&idx_b),
            (Some(_), None) => return std::cmp::Ordering::Less,
            (None, Some(_)) => return std::cmp::Ordering::Greater,
            _ => {}
        }

        match (a.created_at, b.created_at) {
            (Some(time_a), Some(time_b)) => return time_a.cmp(&time_b),
            (Some(_), None) => return std::cmp::Ordering::Greater,
            (None, Some(_)) => return std::cmp::Ordering::Less,
            _ => {}
        }

        a.name.cmp(&b.name)
    });
    sorted
}

fn provider_hint(provider: &Provider) -> Option<String> {
    if let Some(notes) = provider
        .notes
        .as_deref()
        .and_then(|notes| notes.lines().next())
        .map(str::trim)
        .filter(|notes| !notes.is_empty())
    {
        return Some(truncate_chars(notes, 24));
    }
    let url = provider.website_url.as_deref()?.trim();
    let host = url
        .split_once("://")
        .map_or(url, |(_, rest)| rest)
        .split(['/', '?', '#'])
        .next()?
        .trim();
    (!host.is_empty()).then(|| host.to_string())
}

fn provider_entry(app: &AppType, provider: &Provider) -> ProviderEntry {
    ProviderEntry {
        id: provider.id.clone(),
        name: provider.name.clone(),
        hint: provider_hint(provider),
        needs_routing: provider_needs_routing(app, provider),
        official: is_official_account(app, provider),
        blocked_from_routing: blocked_from_routing(app, provider),
    }
}

fn tray_mode(app_state: &AppState, app: &AppType) -> TrayMode {
    if *app == AppType::ClaudeDesktop {
        return TrayMode::Desktop;
    }
    if !crate::mode::current::is_proxy(app) {
        return TrayMode::Direct;
    }
    if crate::mode::stack::stack_mode_now(app) {
        return TrayMode::Stack;
    }
    let (_, auto_failover) = app_state.db.get_proxy_flags_sync(app.as_str());
    if auto_failover {
        TrayMode::Failover
    } else {
        TrayMode::Route
    }
}

fn collect_app_snapshot(
    app_state: &AppState,
    texts: &TrayTexts,
    settings: &crate::settings::AppSettings,
    app: &AppType,
    service_running: Option<bool>,
    profiles: &[crate::database::Profile],
) -> Result<AppSnapshot, AppError> {
    let rows = app_state.db.get_all_providers(app.as_str())?;
    let providers: Vec<ProviderEntry> = sort_providers(&rows)
        .into_iter()
        .map(|(_, provider)| provider_entry(app, provider))
        .collect();
    // In proxy mode, it is the provider the proxy routes to (including one switched to by
    // failover).
    let current_id = crate::mode::current::provider_for(
        &app_state.db,
        app,
        crate::mode::current::Purpose::InUse,
    )?
    .filter(|id| rows.contains_key(id));
    let mode = tray_mode(app_state, app);

    let queue = if mode == TrayMode::Failover {
        app_state
            .db
            .get_failover_queue(app.as_str())?
            .into_iter()
            .map(|item| item.provider_id)
            .filter(|id| rows.contains_key(id))
            .collect()
    } else {
        Vec::new()
    };
    let stack_members = if mode == TrayMode::Stack {
        crate::mode::state::stack(
            &crate::live::engine::DeviceStore::for_device(),
            app.as_str(),
        )?
        .members
    } else {
        Vec::new()
    };

    let quota = current_id.as_deref().and_then(|id| {
        let provider = rows.get(id)?;
        usage_view(&app_state.usage_cache, texts, app, provider, id)
    });

    let profiles = crate::services::profile::ProfileScope::for_app(app)
        .filter(|_| settings.show_profile_switcher && !profiles.is_empty())
        .map(|scope| -> Result<ProfileSection, AppError> {
            Ok(ProfileSection {
                scope: scope.as_str(),
                items: profiles
                    .iter()
                    .map(|profile| (profile.id.clone(), profile.name.clone()))
                    .collect(),
                current: app_state
                    .db
                    .get_current_profile_id(scope.as_str())?
                    .filter(|id| !id.is_empty()),
            })
        })
        .transpose()?;

    let mut snapshot = AppSnapshot {
        app: app.clone(),
        mode,
        providers,
        current_id,
        queue,
        stack_members,
        quota,
        service_down: false,
        needs_attention: false,
        profiles,
    };
    snapshot.service_down = service_running == Some(false) && snapshot.uses_service();
    Ok(snapshot)
}

// ─── Problem area state ─────────────────────────────────────────────────────────────

/// Don't report "routing service not running" before the startup process (setting up routing,
/// launching the Desktop mapping service) finishes: at that point it hasn't started yet anyway.
static STARTUP_SETTLED: AtomicBool = AtomicBool::new(false);
/// Apps that could not be set up at startup and fell back to direct (the tray keeps its own copy;
/// the UI still takes its copy as before).
static ATTACH_FAILURES: Lazy<Mutex<Vec<(AppType, bool)>>> = Lazy::new(|| Mutex::new(Vec::new()));

/// Apps whose switch failed in the tray. Spec 5.5: they disappear only once dealt with (a later
/// successful switch of the same app, or its page having been opened), not expiring by time.
struct SwitchFailure {
    app: AppType,
    reason: String,
}

static SWITCH_FAILURES: Lazy<Mutex<Vec<SwitchFailure>>> = Lazy::new(|| Mutex::new(Vec::new()));
/// The parts of the menu that go stale by themselves as of the last build; compared when hovering
/// the icon / starting or stopping the routing service, and rebuild only if changed.
static LAST_STATUS: Lazy<Mutex<MenuStatus>> = Lazy::new(|| Mutex::new(MenuStatus::default()));

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Startup process finished: record the apps that fell back to direct at startup and rebuild the
/// menu once.
pub fn mark_startup_settled(app: &tauri::AppHandle) {
    {
        let mut failures = lock(&ATTACH_FAILURES);
        for failure in crate::mode::controller::startup_attach_failures_snapshot() {
            if let Ok(app_type) = failure.app_type.parse::<AppType>() {
                if !failures.iter().any(|(existing, _)| *existing == app_type) {
                    failures.push((app_type, failure.stack));
                }
            }
        }
    }
    STARTUP_SETTLED.store(true, Ordering::Release);
    refresh_tray_menu(app);
}

/// Clear an app's problem rows, returning whether anything was cleared.
fn clear_app_problems(app: &AppType) -> bool {
    let mut attach = lock(&ATTACH_FAILURES);
    let mut switch = lock(&SWITCH_FAILURES);
    let before = attach.len() + switch.len();
    attach.retain(|(existing, _)| existing != app);
    switch.retain(|failure| failure.app != *app);
    attach.len() + switch.len() != before
}

/// The main UI opened an app's page: this app's problem rows count as handled (spec 5.5, "opened
/// the corresponding page").
#[tauri::command]
pub fn tray_app_page_seen(app: tauri::AppHandle, app_type: String) {
    let Ok(app_type) = app_type.parse::<AppType>() else {
        return;
    };
    if clear_app_problems(&app_type) {
        schedule_tray_status_check(&app);
    }
}

fn record_switch_failure(app: &AppType, reason: String) {
    let mut failures = lock(&SWITCH_FAILURES);
    failures.retain(|failure| failure.app != *app);
    failures.push(SwitchFailure {
        app: app.clone(),
        reason,
    });
}

fn service_running(app_state: &AppState) -> Option<bool> {
    if !STARTUP_SETTLED.load(Ordering::Acquire) {
        return None;
    }
    app_state.proxy_service.running_now()
}

/// Problem list. `modes` is the current modes of the visible apps (apps that have re-entered
/// routing are no longer reported as "fell back to direct").
fn collect_problems(
    service_down_port: Option<u16>,
    visible: &[(AppType, bool)],
) -> Vec<TrayProblem> {
    let mut problems = Vec::new();
    if let Some(port) = service_down_port {
        problems.push(TrayProblem::ServiceDown { port });
    }
    {
        let mut failures = lock(&ATTACH_FAILURES);
        // Apps that have re-entered routing / aggregation are no longer reported.
        failures.retain(|(app, _)| {
            visible
                .iter()
                .find(|(visible_app, _)| visible_app == app)
                .is_none_or(|(_, direct)| *direct)
        });
        for (app, stack) in failures.iter() {
            if visible.iter().any(|(visible_app, _)| visible_app == app) {
                problems.push(TrayProblem::AttachFailed {
                    app: app.clone(),
                    stack: *stack,
                });
            }
        }
    }
    {
        let failures = lock(&SWITCH_FAILURES);
        for failure in failures.iter() {
            if visible.iter().any(|(app, _)| *app == failure.app) {
                problems.push(TrayProblem::SwitchFailed {
                    app: failure.app.clone(),
                    reason: failure.reason.clone(),
                });
            }
        }
    }
    problems
}

/// Affected app rows end with "需要处理" (needs attention) (no quota is written then, to keep it
/// short).
fn mark_attention(snapshots: &mut [AppSnapshot], problems: &[TrayProblem]) {
    for snapshot in snapshots.iter_mut() {
        snapshot.needs_attention = snapshot.service_down
            || problems.iter().any(|problem| {
                matches!(problem, TrayProblem::AttachFailed { app, .. } if *app == snapshot.app)
            });
    }
}

// ─── Feedback row ───────────────────────────────────────────────────────────────────

/// How long the feedback row is shown (Linux has no click events, so only by time).
const FEEDBACK_TTL: std::time::Duration = std::time::Duration::from_secs(2 * 60);

/// After an operation in the tray that needs a restart to take effect (or that applied a project),
/// the grey line at the top the next time the menu is opened. Store the structure, not the text:
/// it is written in the new language after a language change.
#[derive(Debug, Clone, PartialEq)]
enum TrayFeedback {
    /// Codex / Gemini CLI / Grok Build direct switch, or Claude Desktop switch.
    Switched { app: AppType, name: String },
    /// Aggregation default changed: the model list published to the client changes with it.
    StackDefault { app: AppType, name: String },
    /// Project applied: provider, MCP, Skills and prompts were changed at the same time.
    ProfileApplied { app: AppType, name: String },
}

struct FeedbackRecord {
    feedback: TrayFeedback,
    at: std::time::Instant,
    /// Already shown once in an opened menu (the tray icon was clicked).
    seen: bool,
}

static FEEDBACK: Lazy<Mutex<Option<FeedbackRecord>>> = Lazy::new(|| Mutex::new(None));

/// Whether to say something after a successful switch: only for clients that read configuration
/// only at startup; Claude Code direct, and switching providers under routing / failover, take
/// effect immediately, so say nothing.
fn switch_feedback(app: &AppType, mode: TrayMode, name: String) -> Option<TrayFeedback> {
    match mode {
        TrayMode::Desktop => Some(TrayFeedback::Switched {
            app: app.clone(),
            name,
        }),
        TrayMode::Direct
            if matches!(app, AppType::Codex | AppType::Gemini | AppType::GrokBuild) =>
        {
            Some(TrayFeedback::Switched {
                app: app.clone(),
                name,
            })
        }
        TrayMode::Stack => Some(TrayFeedback::StackDefault {
            app: app.clone(),
            name,
        }),
        _ => None,
    }
}

/// Record the result of the latest tray operation (overwriting the previous one). The caller then
/// rebuilds the menu.
fn record_feedback(app: &tauri::AppHandle, feedback: TrayFeedback) {
    *lock(&FEEDBACK) = Some(FeedbackRecord {
        feedback,
        at: std::time::Instant::now(),
        seen: false,
    });
    // Linux has no hover / click events, so rebuild once when the time is up to take it away.
    // Other platforms rebuild when the icon is hovered, so no timed rebuild here, to avoid
    // closing a menu that is open.
    #[cfg(target_os = "linux")]
    {
        let app = app.clone();
        std::thread::spawn(move || {
            std::thread::sleep(FEEDBACK_TTL + std::time::Duration::from_secs(1));
            refresh_tray_if_status_changed(&app);
        });
    }
    #[cfg(not(target_os = "linux"))]
    let _ = app;
}

/// The feedback that should be shown now: not expired and not yet shown in an opened menu.
fn current_feedback() -> Option<TrayFeedback> {
    let mut record = lock(&FEEDBACK);
    if record
        .as_ref()
        .is_some_and(|r| r.seen || r.at.elapsed() >= FEEDBACK_TTL)
    {
        *record = None;
    }
    record.as_ref().map(|r| r.feedback.clone())
}

/// The tray icon was clicked: if the menu popping up this time already has the feedback row, count
/// it as shown; it is taken away on the next rebuild (when hovering the icon). Only clicks that
/// pop up the menu count: a Windows left click opens the main UI and does not count.
pub fn note_tray_click(button: tauri::tray::MouseButton) {
    let opens_menu = match button {
        tauri::tray::MouseButton::Right => true,
        tauri::tray::MouseButton::Left => !cfg!(target_os = "windows"),
        _ => false,
    };
    if opens_menu {
        if let Some(record) = lock(&FEEDBACK).as_mut() {
            record.seen = true;
        }
    }
}

fn feedback_text(texts: &TrayTexts, feedback: &TrayFeedback) -> String {
    let (template, app, name) = match feedback {
        TrayFeedback::Switched { app, name } => (texts.feedback_switched, app, name),
        TrayFeedback::StackDefault { app, name } => (texts.feedback_stack_default, app, name),
        TrayFeedback::ProfileApplied { app, name } => (texts.feedback_profile, app, name),
    };
    fill(
        template,
        &[
            ("app", app_display_name(app)),
            ("name", &truncate_chars(name, MAX_NAME_CHARS)),
        ],
    )
}

/// The parts of the menu that go stale by themselves: the problem area, the feedback row, and
/// whether "退出" (Quit) states the consequence.
#[derive(Debug, Clone, Default, PartialEq)]
struct MenuStatus {
    problems: Vec<TrayProblem>,
    feedback: Option<TrayFeedback>,
    routing_in_use: bool,
}

// ─── Menu model (pure data) ────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq)]
enum TrayEntry {
    Item {
        id: String,
        text: String,
        enabled: bool,
    },
    Check {
        id: String,
        text: String,
        enabled: bool,
        checked: bool,
    },
    Submenu {
        id: String,
        text: String,
        /// App row: on quota updates, its title is changed in place according to this.
        app: Option<AppType>,
        children: Vec<TrayEntry>,
    },
    Separator,
}

impl TrayEntry {
    fn item(id: impl Into<String>, text: impl Into<String>) -> Self {
        Self::Item {
            id: id.into(),
            text: text.into(),
            enabled: true,
        }
    }

    fn label(id: impl Into<String>, text: impl Into<String>) -> Self {
        Self::Item {
            id: id.into(),
            text: text.into(),
            enabled: false,
        }
    }

    fn check(id: impl Into<String>, text: impl Into<String>, enabled: bool, checked: bool) -> Self {
        Self::Check {
            id: id.into(),
            text: text.into(),
            enabled,
            checked,
        }
    }
}

fn provider_id_for(app: &AppType, provider_id: &str) -> String {
    format!("prov:{}:{provider_id}", app.as_str())
}

fn problem_text(texts: &TrayTexts, problem: &TrayProblem) -> String {
    match problem {
        TrayProblem::ServiceDown { port } => {
            fill(texts.problem_service_down, &[("port", &port.to_string())])
        }
        TrayProblem::AttachFailed { app, stack } => fill(
            texts.problem_attach_failed,
            &[
                ("app", app_display_name(app)),
                (
                    "mode",
                    if *stack {
                        texts.mode_stack
                    } else {
                        texts.mode_route
                    },
                ),
            ],
        ),
        TrayProblem::SwitchFailed { app, reason } => fill(
            texts.problem_switch_failed,
            &[
                ("app", app_display_name(app)),
                ("reason", &truncate_chars(reason, MAX_REASON_CHARS)),
            ],
        ),
    }
}

fn problem_id(problem: &TrayProblem) -> String {
    match problem {
        TrayProblem::ServiceDown { .. } => "nav:settings:routing".to_string(),
        TrayProblem::AttachFailed { app, .. } => format!("nav:app:{}:attach", app.as_str()),
        TrayProblem::SwitchFailed { app, .. } => format!("nav:app:{}:failed", app.as_str()),
    }
}

/// App row title: `<app full name> · [mode word · ]<provider in use>[ · <quota>][ · running low][
/// · needs attention]`.
fn app_row_title(texts: &TrayTexts, snapshot: &AppSnapshot) -> String {
    let mut parts: Vec<String> = vec![app_display_name(&snapshot.app).to_string()];
    let current = snapshot.current();
    let mode_word = match snapshot.mode {
        TrayMode::Route | TrayMode::Failover => Some(texts.mode_route),
        TrayMode::Stack => Some(texts.mode_stack),
        TrayMode::Desktop if current.is_some_and(|p| p.needs_routing) => Some(texts.mode_mapping),
        _ => None,
    };
    if let Some(word) = mode_word {
        parts.push(word.to_string());
    }
    if let Some(provider) = current {
        parts.push(truncate_chars(&provider.name, MAX_NAME_CHARS));
    }
    if snapshot.needs_attention {
        parts.push(texts.needs_attention.to_string());
    } else if let Some((quota, almost_out)) = snapshot.quota.as_ref().and_then(quota_title) {
        if !quota.is_empty() {
            parts.push(quota);
        }
        if almost_out {
            parts.push(texts.almost_out.to_string());
        }
    }
    parts.join(" · ")
}

/// Display names of the listed providers: truncated; duplicates get a note / URL appended, or
/// failing that a sequence number.
fn display_names(providers: &[&ProviderEntry]) -> Vec<String> {
    providers
        .iter()
        .enumerate()
        .map(|(index, provider)| {
            let name = truncate_chars(&provider.name, MAX_NAME_CHARS);
            let same: Vec<usize> = providers
                .iter()
                .enumerate()
                .filter(|(_, other)| other.name.trim() == provider.name.trim())
                .map(|(i, _)| i)
                .collect();
            if same.len() < 2 {
                return name;
            }
            match provider.hint.as_deref() {
                Some(hint) => format!("{name} · {hint}"),
                None => {
                    let ordinal = same.iter().position(|i| *i == index).unwrap_or(0) + 1;
                    format!("{name} #{ordinal}")
                }
            }
        })
        .collect()
}

fn provider_rows(texts: &TrayTexts, snapshot: &AppSnapshot) -> Vec<TrayEntry> {
    let app = &snapshot.app;
    let current = snapshot.current_id.as_deref();
    let is_current = |p: &ProviderEntry| current == Some(p.id.as_str());
    match snapshot.mode {
        TrayMode::Direct => {
            let listed: Vec<&ProviderEntry> = snapshot.providers.iter().collect();
            let names = display_names(&listed);
            listed
                .iter()
                .zip(names)
                .map(|(p, name)| {
                    if p.needs_routing {
                        // Cannot switch directly under direct mode: open the app page and show
                        // the same "需要路由" (needs routing) dialog as the main UI.
                        TrayEntry::item(
                            format!("nav:needs:{}:{}", app.as_str(), p.id),
                            format!("{name}{}", texts.needs_routing_suffix),
                        )
                    } else {
                        TrayEntry::check(provider_id_for(app, &p.id), name, true, is_current(p))
                    }
                })
                .collect()
        }
        TrayMode::Route => {
            let listed: Vec<&ProviderEntry> = snapshot.providers.iter().collect();
            let names = display_names(&listed);
            listed
                .iter()
                .zip(names)
                .map(|(p, name)| {
                    if p.blocked_from_routing {
                        TrayEntry::label(
                            format!("info:{}:blocked:{}", app.as_str(), p.id),
                            format!("{name}{}", texts.official_blocked_suffix),
                        )
                    } else {
                        TrayEntry::check(provider_id_for(app, &p.id), name, true, is_current(p))
                    }
                })
                .collect()
        }
        TrayMode::Failover => {
            // Read-only: only lists the queue, with the check mark on the one currently routed
            // to; the tray no longer silently turns failover off (#6022).
            let listed: Vec<&ProviderEntry> = snapshot
                .queue
                .iter()
                .filter_map(|id| snapshot.providers.iter().find(|p| p.id == *id))
                .collect();
            let names = display_names(&listed);
            let mut rows = vec![TrayEntry::label(
                format!("info:{}:failover", app.as_str()),
                texts.failover_note,
            )];
            rows.extend(
                listed
                    .iter()
                    .zip(names)
                    .enumerate()
                    .map(|(index, (p, name))| {
                        TrayEntry::check(
                            provider_id_for(app, &p.id),
                            format!("{}. {name}", index + 1),
                            false,
                            is_current(p),
                        )
                    }),
            );
            rows
        }
        TrayMode::Stack => {
            // Lists only the members and the official cards that can be default (Codex official
            // cards cannot join aggregation but can be default); clicking one = set as default.
            let listed: Vec<&ProviderEntry> = snapshot
                .providers
                .iter()
                .filter(|p| {
                    is_current(p)
                        || (!p.blocked_from_routing
                            && (snapshot.stack_members.contains(&p.id) || p.official))
                })
                .collect();
            let names = display_names(&listed);
            listed
                .iter()
                .zip(names)
                .map(|(p, name)| {
                    TrayEntry::check(provider_id_for(app, &p.id), name, true, is_current(p))
                })
                .collect()
        }
        TrayMode::Desktop => {
            let listed: Vec<&ProviderEntry> = snapshot.providers.iter().collect();
            let names = display_names(&listed);
            listed
                .iter()
                .zip(names)
                .map(|(p, name)| {
                    let text = if p.needs_routing {
                        format!("{name}{}", texts.mapping_suffix)
                    } else {
                        name
                    };
                    TrayEntry::check(provider_id_for(app, &p.id), text, true, is_current(p))
                })
                .collect()
        }
    }
}

fn app_children(
    texts: &TrayTexts,
    snapshot: &AppSnapshot,
    now: chrono::DateTime<chrono::Local>,
) -> Vec<TrayEntry> {
    let app = snapshot.app.as_str();
    let mut children = Vec::new();

    let header = match snapshot.mode {
        TrayMode::Direct => Some(texts.header_direct.to_string()),
        TrayMode::Route => Some(texts.header_route.to_string()),
        TrayMode::Failover => Some(texts.header_failover.to_string()),
        // Aggregation: the title names the default provider (the checked one); fall back to a
        // generic name when there is no default yet.
        TrayMode::Stack => Some(match snapshot.current() {
            Some(current) => fill(
                texts.header_stack_default,
                &[("name", &truncate_chars(&current.name, MAX_NAME_CHARS))],
            ),
            None => texts.header_stack.to_string(),
        }),
        TrayMode::Desktop => None,
    };
    if let Some(header) = header {
        children.push(TrayEntry::label(format!("info:{app}:header"), header));
    }
    if snapshot.mode == TrayMode::Desktop && snapshot.service_down {
        if let Some(current) = snapshot.current() {
            children.push(TrayEntry::item(
                format!("nav:app:{app}:service"),
                fill(
                    texts.desktop_unavailable,
                    &[("name", &truncate_chars(&current.name, MAX_NAME_CHARS))],
                ),
            ));
            children.push(TrayEntry::Separator);
        }
    }

    children.extend(provider_rows(texts, snapshot));

    // Quota description row: clickable (opens the app page), so the text has normal contrast.
    if let Some(note) = snapshot
        .quota
        .as_ref()
        .and_then(|quota| quota_note(texts, quota, now))
    {
        children.push(TrayEntry::item(format!("nav:app:{app}:quota"), note));
    }

    if let Some(profiles) = &snapshot.profiles {
        children.push(TrayEntry::Separator);
        children.push(TrayEntry::label(
            format!("info:{app}:projects"),
            texts.projects_label,
        ));
        children.push(TrayEntry::check(
            format!("profile_none_{}", profiles.scope),
            texts.no_project_label,
            true,
            profiles.current.is_none(),
        ));
        for (id, name) in &profiles.items {
            children.push(TrayEntry::check(
                format!("profile_{}_{id}", profiles.scope),
                truncate_chars(name, MAX_NAME_CHARS),
                true,
                profiles.current.as_deref() == Some(id.as_str()),
            ));
        }
    }

    children.push(TrayEntry::Separator);
    children.push(TrayEntry::item(
        format!("nav:app:{app}"),
        fill(
            texts.open_app_page,
            &[("app", app_display_name(&snapshot.app))],
        ),
    ));
    children
}

fn app_entry(
    texts: &TrayTexts,
    snapshot: &AppSnapshot,
    now: chrono::DateTime<chrono::Local>,
) -> TrayEntry {
    let app = snapshot.app.as_str();
    if snapshot.providers.is_empty() {
        return TrayEntry::item(
            format!("nav:add:{app}"),
            format!(
                "{} · {}",
                app_display_name(&snapshot.app),
                texts.add_provider
            ),
        );
    }
    TrayEntry::Submenu {
        id: format!("submenu_{app}"),
        text: app_row_title(texts, snapshot),
        app: Some(snapshot.app.clone()),
        children: app_children(texts, snapshot, now),
    }
}

fn build_menu_model(
    texts: &TrayTexts,
    status: &MenuStatus,
    apps: &[AppSnapshot],
    lightweight: bool,
    now: chrono::DateTime<chrono::Local>,
) -> Vec<TrayEntry> {
    let mut menu = Vec::new();
    let problems = &status.problems;

    if !problems.is_empty() {
        for problem in problems.iter().take(MAX_PROBLEM_ROWS) {
            menu.push(TrayEntry::item(
                problem_id(problem),
                problem_text(texts, problem),
            ));
        }
        if problems.len() > MAX_PROBLEM_ROWS {
            let count = (problems.len() - MAX_PROBLEM_ROWS).to_string();
            menu.push(TrayEntry::item(
                "nav:main",
                fill(texts.problem_more, &[("count", &count)]),
            ));
        }
    }
    // Feedback row: grey text, not clickable, just states the result (same wording as the main UI
    // toast).
    if let Some(feedback) = &status.feedback {
        menu.push(TrayEntry::label(
            "info:feedback",
            feedback_text(texts, feedback),
        ));
    }
    if !problems.is_empty() || status.feedback.is_some() {
        menu.push(TrayEntry::Separator);
    }

    // The tray is the only entry point when the window can't be brought back, so "打开 MultiClaude"
    // (Open MultiClaude) is always at the top.
    menu.push(TrayEntry::item("show_main", texts.show_main));
    menu.push(TrayEntry::Separator);

    if !apps.is_empty() {
        menu.extend(apps.iter().map(|snapshot| app_entry(texts, snapshot, now)));
        menu.push(TrayEntry::Separator);
    }

    menu.push(TrayEntry::check(
        "lightweight_mode",
        texts.lightweight_mode,
        true,
        lightweight,
    ));
    menu.push(TrayEntry::Separator);
    menu.push(TrayEntry::item("open_website", texts.open_website));
    // Not replaced by the system's built-in quit: that does not go through the app.exit(0) exit
    // flow, so pointing clients back to direct and stopping the service could only be done with a
    // time limit in RunEvent::Exit (see cleanup_before_system_exit in lib.rs). When some app is
    // using the routing service, state this consequence on "退出" (Quit) (the consequence goes into
    // the button text, not into an explanation).
    menu.push(TrayEntry::item(
        "quit",
        if status.routing_in_use {
            texts.quit_stops_routing
        } else {
            texts.quit
        },
    ));
    menu
}

// ─── Read state → model ─────────────────────────────────────────────────────────────

struct TrayModel {
    entries: Vec<TrayEntry>,
    status: MenuStatus,
}

fn collect_snapshots(
    app_state: &AppState,
    texts: &TrayTexts,
) -> Result<(Vec<AppSnapshot>, Vec<TrayProblem>), AppError> {
    let settings = crate::settings::get_settings();
    let visible_apps = settings.visible_apps.clone().unwrap_or_default();
    let running = service_running(app_state);
    let profiles = if settings.show_profile_switcher {
        app_state.db.get_all_profiles()?
    } else {
        Vec::new()
    };

    let mut snapshots = Vec::new();
    for app in TRAY_APPS.iter().filter(|app| visible_apps.is_visible(app)) {
        snapshots.push(collect_app_snapshot(
            app_state, texts, &settings, app, running, &profiles,
        )?);
    }

    let port = snapshots
        .iter()
        .any(|snapshot| snapshot.service_down)
        .then(|| app_state.db.get_proxy_client_endpoint_sync().1);
    let visible: Vec<(AppType, bool)> = snapshots
        .iter()
        .map(|snapshot| (snapshot.app.clone(), snapshot.mode == TrayMode::Direct))
        .collect();
    let problems = collect_problems(port, &visible);
    mark_attention(&mut snapshots, &problems);
    Ok((snapshots, problems))
}

fn collect_status(
    app_state: &AppState,
    texts: &TrayTexts,
) -> Result<(Vec<AppSnapshot>, MenuStatus), AppError> {
    let (snapshots, problems) = collect_snapshots(app_state, texts)?;
    let status = MenuStatus {
        problems,
        feedback: current_feedback(),
        routing_in_use: routing_in_use(app_state),
    };
    Ok((snapshots, status))
}

fn collect_model(app_state: &AppState, texts: &TrayTexts) -> Result<TrayModel, AppError> {
    let (snapshots, status) = collect_status(app_state, texts)?;
    let entries = build_menu_model(
        texts,
        &status,
        &snapshots,
        crate::lightweight::is_lightweight_mode(),
        chrono::Local::now(),
    );
    Ok(TrayModel { entries, status })
}

/// Cases where quitting would disconnect them: the routing service is running and some app is in
/// routing / aggregation mode, or Claude Desktop is using a model mapping card (the same "in use"
/// rule as `controller::stop_server_if_unused`; hidden apps count too).
fn routing_in_use(app_state: &AppState) -> bool {
    app_state.proxy_service.running_now() == Some(true)
        && (crate::mode::current::proxy_flags(crate::mode::controller::PROXY_APPS).contains(&true)
            || crate::claude_desktop_config::current_provider_uses_proxy(&app_state.db))
}

// ─── Model → Tauri menu ─────────────────────────────────────────────────────────

fn menu_error(e: impl std::fmt::Display) -> AppError {
    AppError::Message(format!("创建托盘菜单失败: {e}"))
}

fn attach_entry(
    app: &tauri::AppHandle,
    entry: &TrayEntry,
    handles: &mut HashMap<AppType, Submenu<tauri::Wry>>,
) -> Result<Option<MenuItemKind<tauri::Wry>>, AppError> {
    Ok(Some(match entry {
        TrayEntry::Separator => return Ok(None),
        TrayEntry::Item { id, text, enabled } => MenuItemKind::MenuItem(
            MenuItem::with_id(app, id.as_str(), text, *enabled, None::<&str>)
                .map_err(menu_error)?,
        ),
        TrayEntry::Check {
            id,
            text,
            enabled,
            checked,
        } => MenuItemKind::Check(
            CheckMenuItem::with_id(app, id.as_str(), text, *enabled, *checked, None::<&str>)
                .map_err(menu_error)?,
        ),
        TrayEntry::Submenu {
            id,
            text,
            app: app_type,
            children,
        } => {
            let mut builder = SubmenuBuilder::with_id(app, id.as_str(), text);
            for child in children {
                builder = match attach_entry(app, child, handles)? {
                    Some(item) => builder.item(&item),
                    None => builder.separator(),
                };
            }
            let submenu = builder.build().map_err(menu_error)?;
            if let Some(app_type) = app_type {
                handles.insert(app_type.clone(), submenu.clone());
            }
            MenuItemKind::Submenu(submenu)
        }
    }))
}

/// Create the dynamic tray menu
pub fn create_tray_menu(
    app: &tauri::AppHandle,
    app_state: &AppState,
) -> Result<Menu<tauri::Wry>, AppError> {
    let texts = TrayTexts::current();
    let model = collect_model(app_state, &texts)?;

    let mut handles = HashMap::new();
    let mut builder = MenuBuilder::new(app);
    for entry in &model.entries {
        builder = match attach_entry(app, entry, &mut handles)? {
            Some(item) => builder.item(&item),
            None => builder.separator(),
        };
    }
    let menu = builder.build().map_err(menu_error)?;

    *lock(&TRAY_SECTION_SUBMENUS) = handles;
    update_problem_indicator(app, &texts, &model.status.problems);
    *lock(&LAST_STATUS) = model.status;
    Ok(menu)
}

// ─── Icon dot and tooltip ───────────────────────────────────────────────────────

/// Maximum characters of the tooltip (the Windows tooltip buffer is 128 UTF-16 units; beyond that
/// the trailing 0 is cut off).
const MAX_TOOLTIP_CHARS: usize = 100;
/// Dot color (for color icons, the same as `--sys-dot` in the design board).
const PROBLEM_DOT_RGB: [u8; 3] = [0xF7, 0x63, 0x0C];
/// Radius of the dot, and radius including the transparent ring around it (as a fraction of the
/// icon side, following the 3.3 / 5.1 circles on the 24px icon in the design board).
const DOT_RADIUS: f32 = 0.15;
const DOT_RING_RADIUS: f32 = 0.21;

/// The tray's normal icon and whether it is a macOS template image: macOS uses a monochrome
/// template image (following the menu bar's light/dark), and if it can't be read, the app icon is
/// used as on other platforms. Read once and cached; the dot is added or removed on top of it when
/// something goes wrong / recovers.
pub fn base_tray_icon(app: &tauri::AppHandle) -> Option<(Image<'static>, bool)> {
    static BASE: OnceLock<Option<(Image<'static>, bool)>> = OnceLock::new();
    BASE.get_or_init(|| {
        #[cfg(target_os = "macos")]
        {
            const ICON_BYTES: &[u8] =
                include_bytes!("../icons/tray/macos/statusbar_template_3x.png");
            match Image::from_bytes(ICON_BYTES) {
                Ok(icon) => return Some((icon, true)),
                Err(err) => {
                    log::warn!("Failed to load macOS tray icon: {err}");
                    log::warn!("Falling back to default window icon for tray");
                }
            }
        }
        match app.default_window_icon() {
            Some(icon) => Some((icon.clone().to_owned(), false)),
            None => {
                log::warn!("Failed to get default window icon for tray");
                None
            }
        }
    })
    .clone()
}

/// Icon when something is wrong: a solid dot in the bottom right corner, with a transparent ring
/// cut around it to separate it from the graphic. A template image only looks at opacity, so the
/// dot is drawn black and tinted by the system according to the menu bar's light/dark (monochrome,
/// distinguished by shape); color images draw an orange dot.
fn icon_with_problem_dot(icon: &Image<'_>, template: bool) -> Image<'static> {
    let (width, height) = (icon.width(), icon.height());
    let mut rgba = icon.rgba().to_vec();
    if width == 0 || height == 0 || rgba.len() != (width as usize) * (height as usize) * 4 {
        return Image::new_owned(rgba, width, height);
    }
    let size = width.min(height) as f32;
    let dot_radius = size * DOT_RADIUS;
    let ring_radius = size * DOT_RING_RADIUS;
    let (cx, cy) = (width as f32 - ring_radius, height as f32 - ring_radius);
    let color = if template { [0, 0, 0] } else { PROBLEM_DOT_RGB };
    let x0 = (cx - ring_radius - 1.0).max(0.0) as u32;
    let y0 = (cy - ring_radius - 1.0).max(0.0) as u32;
    for y in y0..height {
        for x in x0..width {
            let (dx, dy) = (x as f32 + 0.5 - cx, y as f32 + 0.5 - cy);
            let distance = (dx * dx + dy * dy).sqrt();
            // Leave half a pixel on each edge for anti-aliasing.
            let cut = (ring_radius + 0.5 - distance).clamp(0.0, 1.0);
            if cut <= 0.0 {
                continue;
            }
            let i = ((y * width + x) * 4) as usize;
            let fill = (dot_radius + 0.5 - distance).clamp(0.0, 1.0);
            if fill > 0.0 {
                // The dot (including its edge) falls entirely within the transparent ring, where
                // the original pixels underneath have already been cut out.
                rgba[i..i + 3].copy_from_slice(&color);
                rgba[i + 3] = (255.0 * fill).round() as u8;
            } else {
                rgba[i + 3] = (f32::from(rgba[i + 3]) * (1.0 - cut)).round() as u8;
            }
        }
    }
    Image::new_owned(rgba, width, height)
}

/// Tooltip: normally `MultiClaude`, and when something is wrong `MultiClaude · 需要处理：<问题区第一条>`
/// (needs attention: first entry of the problem area). Quota does not count as a problem.
fn tray_tooltip(texts: &TrayTexts, problems: &[TrayProblem]) -> String {
    match problems.first() {
        None => "MultiClaude".to_string(),
        Some(problem) => truncate_chars(
            &fill(
                texts.tooltip_problem,
                &[("problem", &problem_text(texts, problem))],
            ),
            MAX_TOOLTIP_CHARS,
        ),
    }
}

/// What is currently on the tray (whether there is a dot, tooltip); `None` = the tray icon has not
/// been built yet, still as it was when the icon was created.
static APPLIED_INDICATOR: Lazy<Mutex<Option<(bool, String)>>> = Lazy::new(|| Mutex::new(None));

/// When the problem area has content, add a dot to the tray icon and write the first problem in
/// the tooltip; restore the original icon and tooltip when all problems are gone. Act only on
/// change (on Linux every icon change writes a temporary file).
fn update_problem_indicator(app: &tauri::AppHandle, texts: &TrayTexts, problems: &[TrayProblem]) {
    // When the menu is first built at startup, the tray icon doesn't exist yet; wait for the next
    // rebuild.
    let Some(tray) = app.tray_by_id(TRAY_ID) else {
        return;
    };
    let has_dot = !problems.is_empty();
    let tooltip = tray_tooltip(texts, problems);
    // Only compare and bookkeep inside the lock: changing the icon must run on the main thread
    // and can't wait while holding the lock.
    let icon_changed = {
        let mut applied = lock(&APPLIED_INDICATOR);
        if applied.as_ref() == Some(&(has_dot, tooltip.clone())) {
            return;
        }
        let changed = applied.as_ref().map_or(has_dot, |(dot, _)| *dot != has_dot);
        *applied = Some((has_dot, tooltip.clone()));
        changed
    };
    if icon_changed {
        if let Some((base, template)) = base_tray_icon(app) {
            let icon = if has_dot {
                icon_with_problem_dot(&base, template)
            } else {
                base
            };
            if let Err(e) = tray.set_icon(Some(icon)) {
                log::warn!("[Tray] 更新托盘图标失败: {e}");
            }
            // On macOS set_icon clears the template flag, so it must be set again, otherwise the
            // icon is black in a dark menu bar.
            if template {
                if let Err(e) = tray.set_icon_as_template(true) {
                    log::warn!("[Tray] 恢复模板图标标记失败: {e}");
                }
            }
        }
    }
    // Linux (AppIndicator) does not show tooltips; setting it is harmless.
    if let Err(e) = tray.set_tooltip(Some(&tooltip)) {
        log::warn!("[Tray] 更新托盘悬停提示失败: {e}");
    }
}

/// Update the titles of the app rows in place (the path taken on quota changes), to avoid
/// `set_menu` closing a menu the user has open. The handles are filled by the last
/// `create_tray_menu`; when empty (the menu was never built) nothing happens.
fn update_tray_usage_labels(app: &tauri::AppHandle) {
    // On Linux (AppIndicator), `Submenu::set_text` is unreliable and titles become blank (#3385):
    // always rebuild the whole menu.
    #[cfg(target_os = "linux")]
    {
        refresh_tray_menu(app);
    }
    #[cfg(not(target_os = "linux"))]
    {
        let Some(app_state) = app.try_state::<AppState>() else {
            return;
        };
        let texts = TrayTexts::current();
        let Ok((snapshots, _)) = collect_snapshots(app_state.inner(), &texts) else {
            return;
        };
        // Copy the handles out before changing titles: `set_text` must run on the main thread and
        // can't wait while holding the lock.
        let handles = lock(&TRAY_SECTION_SUBMENUS).clone();
        for snapshot in &snapshots {
            let Some(submenu) = handles.get(&snapshot.app) else {
                continue;
            };
            if let Err(e) = submenu.set_text(app_row_title(&texts, snapshot)) {
                log::debug!(
                    "[Tray] 更新{}子菜单标题失败: {e}",
                    app_display_name(&snapshot.app)
                );
            }
        }
    }
}

pub fn refresh_tray_menu(app: &tauri::AppHandle) {
    if let Some(state) = app.try_state::<AppState>() {
        match create_tray_menu(app, state.inner()) {
            Ok(new_menu) => {
                if let Some(tray) = app.tray_by_id(TRAY_ID) {
                    if let Err(e) = tray.set_menu(Some(new_menu)) {
                        log::error!("刷新托盘菜单失败: {e}");
                    }
                }
            }
            Err(e) => log::error!("创建托盘菜单失败: {e}"),
        }
    }
}

/// When hovering over the tray icon: if the problem area should appear / disappear (the routing
/// service stopped, then started again), or the feedback row has been shown or has expired,
/// rebuild the menu. Rebuild only on change; the menu is not open yet, so it won't be closed.
pub fn refresh_tray_if_problems_changed(app: &tauri::AppHandle) {
    static LAST_CHECK: Mutex<Option<std::time::Instant>> = Mutex::new(None);
    {
        let mut last = lock(&LAST_CHECK);
        if last.is_some_and(|at| at.elapsed() < std::time::Duration::from_secs(1)) {
            return;
        }
        *last = Some(std::time::Instant::now());
    }
    schedule_tray_status_check(app);
}

/// After the routing service starts / stops: the dot, problem area and the consequence on "退出"
/// (Quit) may need to change. Compare on a background thread and rebuild only if changed (the
/// caller may be in an async task, or may be waiting for the main thread).
pub fn schedule_tray_status_check(app: &tauri::AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || refresh_tray_if_status_changed(&app));
}

fn refresh_tray_if_status_changed(app: &tauri::AppHandle) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    let texts = TrayTexts::current();
    let Ok((_, status)) = collect_status(state.inner(), &texts) else {
        return;
    };
    if *lock(&LAST_STATUS) != status {
        refresh_tray_menu(app);
    }
}

// ─── Clicks ────────────────────────────────────────────────────────────────────

/// Where the tray makes the main UI go (`tray-navigate` event + `take_tray_navigation` command).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrayNavigation {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    /// Settings group (`routing`)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub section: Option<String>,
    /// `needsRoute`: show the "需要路由" (needs routing) dialog; `add`: start adding a provider
    #[serde(skip_serializing_if = "Option::is_none")]
    pub intent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
}

impl TrayNavigation {
    fn is_empty(&self) -> bool {
        self.app.is_none() && self.section.is_none()
    }
}

/// Navigation waiting for the main UI to take: in lightweight mode the window is newly created,
/// and the frontend may not be listening yet when the event is emitted.
static PENDING_NAVIGATION: Lazy<Mutex<Option<TrayNavigation>>> = Lazy::new(|| Mutex::new(None));

/// Parse `nav:…` menu ids: `nav:main`, `nav:settings:<group>`, `nav:app:<app>[:…]`,
/// `nav:add:<app>`, `nav:needs:<app>:<provider id>`.
fn parse_nav_id(id: &str) -> Option<TrayNavigation> {
    let rest = id.strip_prefix("nav:")?;
    let mut parts = rest.splitn(3, ':');
    let kind = parts.next()?;
    let target = parts.next();
    let tail = parts.next();
    let app = |value: &str| {
        value
            .parse::<AppType>()
            .ok()
            .map(|app| app.as_str().to_string())
    };
    Some(match kind {
        "main" => TrayNavigation::default(),
        "settings" => TrayNavigation {
            section: Some(target?.to_string()),
            ..Default::default()
        },
        "app" => TrayNavigation {
            app: Some(app(target?)?),
            ..Default::default()
        },
        "add" => TrayNavigation {
            app: Some(app(target?)?),
            intent: Some("add".to_string()),
            ..Default::default()
        },
        "needs" => TrayNavigation {
            app: Some(app(target?)?),
            intent: Some("needsRoute".to_string()),
            provider_id: Some(tail.filter(|id| !id.is_empty())?.to_string()),
            ..Default::default()
        },
        _ => return None,
    })
}

/// The main UI takes the navigation left by the tray (cleared once taken).
#[tauri::command]
pub fn take_tray_navigation() -> Option<TrayNavigation> {
    lock(&PENDING_NAVIGATION).take()
}

fn navigate(app: &tauri::AppHandle, navigation: TrayNavigation) {
    if let Some(app_type) = navigation
        .app
        .as_deref()
        .and_then(|value| value.parse::<AppType>().ok())
    {
        // Once the corresponding page has been opened, this app's problem rows count as seen.
        clear_app_problems(&app_type);
    }
    let pending = !navigation.is_empty();
    if pending {
        *lock(&PENDING_NAVIGATION) = Some(navigation);
    }
    show_main_window(app);
    if pending {
        if let Err(e) = app.emit("tray-navigate", ()) {
            log::error!("发射 tray-navigate 事件失败: {e}");
        }
    }
    refresh_tray_menu(app);
}

/// Show and focus the main window; rebuild the window in lightweight mode.
pub fn show_main_window(app: &tauri::AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        #[cfg(target_os = "windows")]
        {
            let _ = window.set_skip_taskbar(false);
        }
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        #[cfg(target_os = "linux")]
        {
            crate::linux_fix::nudge_main_window(window.clone(), "tray-show-main");
        }
        #[cfg(target_os = "macos")]
        {
            apply_tray_policy(app, true);
        }
    } else if crate::lightweight::is_lightweight_mode() {
        if let Err(e) = crate::lightweight::exit_lightweight_mode(app) {
            log::error!("退出轻量模式重建窗口失败: {e}");
        }
    }
}

/// Handle project Profile tray events, returning whether it was handled
///
/// Event ids look like `profile_<scope>_<uuid>` (the same project has one item in each app submenu
/// and, when applied, affects only that group); `profile_none_<scope>` means "no project" for a
/// group (only clears that group's marker, without changing configuration).
pub fn handle_profile_tray_event(app: &tauri::AppHandle, event_id: &str) -> bool {
    let Some(suffix) = event_id.strip_prefix("profile_") else {
        return false;
    };

    if let Some(scope_str) = suffix.strip_prefix("none_") {
        let Ok(scope) = crate::services::profile::ProfileScope::parse(scope_str) else {
            log::error!("未知的项目分组托盘事件: {event_id}");
            return true;
        };
        if let Some(app_state) = app.try_state::<AppState>() {
            if let Err(e) = app_state.db.set_current_profile_id(scope.as_str(), None) {
                log::error!("清除当前项目失败: {e}");
            }
        }
        // Notify the main window to refresh (profileId=null means the current project of that
        // group has been cleared)
        if let Err(e) = app.emit(
            "profile-applied",
            serde_json::json!({ "profileId": null, "scope": scope.as_str() }),
        ) {
            log::error!("发射 profile-applied 事件失败: {e}");
        }
        refresh_tray_menu(app);
        return true;
    }

    // scope is a fixed enum string (without underscores) and uuid contains only hyphens, so the
    // first underscore is the boundary
    let Some((scope_str, profile_id)) = suffix.split_once('_') else {
        log::error!("无法解析项目托盘事件: {event_id}");
        return true;
    };
    let Ok(scope) = crate::services::profile::ProfileScope::parse(scope_str) else {
        log::error!("未知的项目分组托盘事件: {event_id}");
        return true;
    };

    log::info!("应用项目: {profile_id}（{scope_str} 组）");
    let app_handle = app.clone();
    let profile_id = profile_id.to_string();
    tauri::async_runtime::spawn_blocking(move || {
        let Some(app_state) = app_handle.try_state::<AppState>() else {
            return;
        };
        let desktop_was_mapping = crate::commands::desktop_uses_mapping(app_state.inner(), scope);
        match crate::services::profile::ProfileService::apply(app_state.inner(), &profile_id, scope)
        {
            Ok(warnings) => {
                for warning in &warnings {
                    log::warn!("[Profile] 应用项目 {profile_id} 警告: {warning}");
                }
                for app_type in scope.apps() {
                    clear_app_problems(app_type);
                }
                // Applying a project changes provider, MCP, Skills and prompts at the same time,
                // which is worth mentioning.
                let profile_name = app_state
                    .db
                    .get_profile(&profile_id)
                    .ok()
                    .flatten()
                    .map(|profile| profile.name);
                if let (Some(name), Some(app_type)) = (profile_name, scope.apps().first()) {
                    record_feedback(
                        &app_handle,
                        TrayFeedback::ProfileApplied {
                            app: app_type.clone(),
                            name,
                        },
                    );
                }
                crate::commands::emit_profile_apply_events(
                    &app_handle,
                    app_state.inner(),
                    &profile_id,
                    scope,
                    desktop_was_mapping,
                );
            }
            Err(e) => {
                log::error!("应用项目 {profile_id} 失败: {e}");
                if let Some(app_type) = scope.apps().first() {
                    record_switch_failure(app_type, e.to_string());
                }
                refresh_tray_menu(&app_handle);
            }
        }
    });
    true
}

/// Handle provider tray events (`prov:<app>:<provider id>`)
pub fn handle_provider_tray_event(app: &tauri::AppHandle, event_id: &str) -> bool {
    let Some(rest) = event_id.strip_prefix("prov:") else {
        return false;
    };
    let Some((app_str, provider_id)) = rest.split_once(':') else {
        log::warn!("无法解析供应商托盘事件: {event_id}");
        return true;
    };
    let Ok(app_type) = app_str.parse::<AppType>() else {
        log::warn!("未知应用的供应商托盘事件: {event_id}");
        return true;
    };
    log::info!("托盘切换 {} 到 {provider_id}", app_display_name(&app_type));
    let app_handle = app.clone();
    let provider_id = provider_id.to_string();
    tauri::async_runtime::spawn_blocking(move || {
        let desktop_was_mapping = app_type == AppType::ClaudeDesktop
            && app_handle.try_state::<AppState>().is_some_and(|state| {
                crate::claude_desktop_config::current_provider_uses_proxy(&state.db)
            });
        match handle_provider_click(&app_handle, &app_type, &provider_id) {
            Ok(ClickOutcome::Switched { mode, name }) => {
                clear_app_problems(&app_type);
                if let Some(feedback) = switch_feedback(&app_type, mode, name) {
                    record_feedback(&app_handle, feedback);
                }
                emit_switched(&app_handle, &app_type, &provider_id);
                if app_type == AppType::ClaudeDesktop {
                    // Switching to a model mapping card requires starting the routing service,
                    // and switching away stops it if nobody else uses it (same as the main UI
                    // `switch_provider`); after aligning, rebuild once more.
                    let handle = app_handle.clone();
                    tauri::async_runtime::spawn(async move {
                        if let Some(state) = handle.try_state::<AppState>() {
                            crate::mode::controller::sync_desktop_mapping_service(
                                state.inner(),
                                desktop_was_mapping,
                            )
                            .await;
                        }
                        refresh_tray_menu(&handle);
                    });
                }
            }
            Ok(ClickOutcome::NeedsRoute) => {
                navigate(
                    &app_handle,
                    TrayNavigation {
                        app: Some(app_type.as_str().to_string()),
                        intent: Some("needsRoute".to_string()),
                        provider_id: Some(provider_id.clone()),
                        ..Default::default()
                    },
                );
                return;
            }
            Ok(ClickOutcome::Unchanged) => {}
            Err(e) => {
                log::error!("托盘切换{}失败: {e}", app_display_name(&app_type));
                record_switch_failure(&app_type, e.to_string());
            }
        }
        // A checkable item flips its own check state when clicked: success, no change and failure
        // must all rebuild according to the actual state.
        refresh_tray_menu(&app_handle);
    });
    true
}

enum ClickOutcome {
    /// Switched over; `mode` is the mode at click time and decides whether to show a feedback row.
    Switched { mode: TrayMode, name: String },
    /// Already in use / failover is on (read-only): do nothing.
    Unchanged,
    /// Clicked a provider that needs routing under direct mode: don't switch directly.
    NeedsRoute,
}

/// Clicking a provider: switching still goes through `ProviderService::switch` (which takes the
/// switch lock before looking at the mode). It no longer turns off automatic failover first
/// (#6022); clicking the already checked one doesn't write the client files again.
fn handle_provider_click(
    app: &tauri::AppHandle,
    app_type: &AppType,
    provider_id: &str,
) -> Result<ClickOutcome, AppError> {
    let Some(app_state) = app.try_state::<AppState>() else {
        return Ok(ClickOutcome::Unchanged);
    };
    let state = app_state.inner();
    let current = crate::mode::current::provider_for(
        &state.db,
        app_type,
        crate::mode::current::Purpose::InUse,
    )?;
    if current.as_deref() == Some(provider_id) {
        return Ok(ClickOutcome::Unchanged);
    }
    let mode = tray_mode(state, app_type);
    if mode == TrayMode::Failover {
        log::info!(
            "{} 的故障转移开着，托盘只读，不切换",
            app_display_name(app_type)
        );
        return Ok(ClickOutcome::Unchanged);
    }
    let provider = state
        .db
        .get_provider_by_id(provider_id, app_type.as_str())?
        .ok_or_else(|| AppError::Message(format!("供应商 {provider_id} 不存在")))?;
    if mode == TrayMode::Direct && provider_needs_routing(app_type, &provider) {
        return Ok(ClickOutcome::NeedsRoute);
    }
    crate::services::ProviderService::switch(state, app_type.clone(), provider_id)?;
    Ok(ClickOutcome::Switched {
        mode,
        name: provider.name,
    })
}

fn emit_switched(app: &tauri::AppHandle, app_type: &AppType, provider_id: &str) {
    let proxy_enabled = crate::mode::current::is_proxy(app_type);
    let auto_failover = app
        .try_state::<AppState>()
        .map(|state| state.db.get_proxy_flags_sync(app_type.as_str()).1)
        .unwrap_or(false);
    let event_data = serde_json::json!({
        "appType": app_type.as_str(),
        "proxyEnabled": proxy_enabled,
        "autoFailoverEnabled": auto_failover,
        "providerId": provider_id
    });
    if let Err(e) = app.emit("proxy-flags-changed", event_data.clone()) {
        log::error!("发射 proxy-flags-changed 事件失败: {e}");
    }
    if let Err(e) = app.emit("provider-switched", event_data) {
        log::error!("发射 provider-switched 事件失败: {e}");
    }
}

#[cfg(target_os = "macos")]
pub fn apply_tray_policy(app: &tauri::AppHandle, dock_visible: bool) {
    use tauri::ActivationPolicy;

    let desired_policy = if dock_visible {
        ActivationPolicy::Regular
    } else {
        ActivationPolicy::Accessory
    };

    if let Err(err) = app.set_dock_visibility(dock_visible) {
        log::warn!("设置 Dock 显示状态失败: {err}");
    }

    if let Err(err) = app.set_activation_policy(desired_policy) {
        log::warn!("设置激活策略失败: {err}");
    }
}

/// Handle tray menu events
pub fn handle_tray_menu_event(app: &tauri::AppHandle, event_id: &str) {
    log::info!("处理托盘菜单事件: {event_id}");

    match event_id {
        "show_main" => show_main_window(app),
        "open_website" => {
            if let Err(e) = app.opener().open_url("https://ccswitch.io", None::<String>) {
                log::error!("打开官方网站失败: {e}");
            }
        }
        "lightweight_mode" => {
            if crate::lightweight::is_lightweight_mode() {
                if let Err(e) = crate::lightweight::exit_lightweight_mode(app) {
                    log::error!("退出轻量模式失败: {e}");
                }
            } else if let Err(e) = crate::lightweight::enter_lightweight_mode(app) {
                log::error!("进入轻量模式失败: {e}");
            }
        }
        "quit" => {
            log::info!("退出应用");
            app.exit(0);
        }
        _ => {
            if let Some(navigation) = parse_nav_id(event_id) {
                navigate(app, navigation);
                return;
            }
            if handle_profile_tray_event(app, event_id) {
                return;
            }
            if handle_provider_tray_event(app, event_id) {
                return;
            }
            log::warn!("未处理的菜单事件: {event_id}");
        }
    }
}

// ─── Quota refresh ─────────────────────────────────────────────────────────────────

static LAST_TRAY_USAGE_REFRESH: Mutex<Option<std::time::Instant>> = Mutex::new(None);
const MIN_TRAY_USAGE_REFRESH_INTERVAL: std::time::Duration = std::time::Duration::from_secs(10);

/// Merge multiple rapidly triggered "soft updates of usage titles": when multiple usage commands
/// succeed at once during a batch refresh, only one in-place batch of `set_text` calls is made.
/// Soft updates are used instead of a full `refresh_tray_menu` rebuild, to avoid the macOS system
/// closing the menu the user has open.
static TRAY_REBUILD_SCHEDULED: AtomicBool = AtomicBool::new(false);

pub fn schedule_tray_refresh(app: &tauri::AppHandle) {
    if TRAY_REBUILD_SCHEDULED.swap(true, Ordering::AcqRel) {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        // 50ms merge window: lets multiple writes triggered by the same round of React Query /
        // tray batch refresh share one title update.
        std::thread::sleep(std::time::Duration::from_millis(50));
        TRAY_REBUILD_SCHEDULED.store(false, Ordering::Release);
        update_tray_usage_labels(&app);
    });
}

/// Refresh in parallel the usage of "the provider in use" for each visible app; success / failure
/// results are both written to `UsageCache` through each command's write-through logic, and the
/// single title update is merged by `schedule_tray_refresh`. An internal 10-second throttle
/// prevents a request avalanche when the mouse repeatedly hovers in and out; when the mutex is
/// poisoned, proceed with the last state so it never blocks permanently.
///
/// The refresh surface matches the display surface of `usage_view` exactly: at most
/// `TRAY_APPS.len()` usage queries per hover; queries follow each provider's usage switch, and
/// Codex managed accounts with no saved switch are enabled by default, as on the cards.
pub(crate) async fn refresh_all_usage_in_tray(app: &tauri::AppHandle) {
    use crate::commands::CopilotAuthState;
    use futures::future::join_all;

    {
        let mut guard = lock(&LAST_TRAY_USAGE_REFRESH);
        let now = std::time::Instant::now();
        if let Some(last) = *guard {
            if now.duration_since(last) < MIN_TRAY_USAGE_REFRESH_INTERVAL {
                return;
            }
        }
        *guard = Some(now);
    }

    let Some(app_state) = app.try_state::<AppState>() else {
        return;
    };

    // Consistent with `create_tray_menu`: apps hidden by the user don't take part in external API
    // queries, to avoid wasting requests, hitting rate limits or repeatedly triggering auth
    // failure logs on unused apps.
    let visible_apps = crate::settings::get_settings()
        .visible_apps
        .unwrap_or_default();

    let mut usage_futures = Vec::new();

    for app_type in TRAY_APPS.iter() {
        if !visible_apps.is_visible(app_type) {
            continue;
        }

        let app_type_str = app_type.as_str();
        let log_name = app_display_name(app_type);

        // Resolve the provider in use; skip silently when unset / on error, consistent with the
        // behavior of create_tray_menu.
        let current_id = match crate::mode::current::provider_for(
            &app_state.db,
            app_type,
            crate::mode::current::Purpose::InUse,
        ) {
            Ok(Some(id)) => id,
            Ok(None) => continue,
            Err(e) => {
                log::warn!("[Tray] 读取{log_name}当前供应商失败: {e}");
                continue;
            }
        };
        // Only the current provider is needed: a by-id query avoids loading the whole app's
        // provider list into memory (the hot path on every hover).
        let current = match app_state.db.get_provider_by_id(&current_id, app_type_str) {
            Ok(Some(p)) => p,
            Ok(None) => continue,
            Err(e) => {
                log::warn!("[Tray] 读取{log_name}当前供应商失败: {e}");
                continue;
            }
        };

        if let Some(source) = tray_usage_source(app_type, &current) {
            let app_clone = app.clone();
            let state = app.state::<AppState>();
            let copilot_state = app.state::<CopilotAuthState>();
            let xai_state = app.state::<crate::commands::XaiOAuthState>();
            let provider_id = current_id.clone();
            let app_str = app_type_str.to_string();
            usage_futures.push(async move {
                let result = match source {
                    TrayUsageSource::ManagedCodex(account_id) => {
                        let codex_state = app.state::<crate::commands::CodexOAuthState>();
                        crate::commands::get_codex_oauth_quota(
                            app_clone,
                            state,
                            Some(account_id),
                            codex_state,
                        )
                        .await
                        .map(|_| ())
                    }
                    TrayUsageSource::Subscription => {
                        crate::commands::get_subscription_quota(app_clone, state, app_str)
                            .await
                            .map(|_| ())
                    }
                    TrayUsageSource::Script => crate::commands::queryProviderUsage(
                        app_clone,
                        state,
                        copilot_state,
                        xai_state,
                        provider_id.clone(),
                        app_str,
                    )
                    .await
                    .map(|_| ()),
                };
                if let Err(e) = result {
                    log::debug!("[Tray] 刷新{log_name}供应商 {provider_id} 用量失败: {e}");
                }
            });
        }
    }

    join_all(usage_futures).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::{UsageData, UsageResult};
    use crate::services::subscription::{
        CredentialStatus, QuotaTier, SubscriptionQuota, TIER_FIVE_HOUR, TIER_GEMINI_FLASH,
        TIER_GEMINI_FLASH_LITE, TIER_GEMINI_PRO, TIER_MONTHLY, TIER_SEVEN_DAY,
        TIER_SEVEN_DAY_FABLE, TIER_SEVEN_DAY_OPUS, TIER_SEVEN_DAY_SONNET, TIER_THIRTY_DAY,
        TIER_WEEKLY_LIMIT,
    };

    fn en() -> TrayTexts {
        TrayTexts::from_language("en")
    }

    fn zh() -> TrayTexts {
        TrayTexts::from_language("zh")
    }

    fn now() -> chrono::DateTime<chrono::Local> {
        chrono::Local::now()
    }

    // ─── Basics ───

    #[test]
    fn tray_id_is_unique_to_app() {
        assert_eq!(TRAY_ID, "cc-switch");
        assert_ne!(TRAY_ID, "main");
    }

    #[test]
    fn tray_lists_switch_apps_in_sidebar_order_without_additive_apps() {
        let names: Vec<&str> = TRAY_APPS.iter().map(app_display_name).collect();
        assert_eq!(
            names,
            [
                "Claude Code",
                "Claude Desktop",
                "Claude Science",
                "Codex",
                "Gemini CLI",
                "Grok Build"
            ]
        );
        for app in TRAY_APPS {
            assert!(!app.is_additive_mode(), "{app:?} 是累加式应用，不进托盘");
        }
    }

    #[test]
    fn locale_maps_traditional_chinese_variants_to_zh_tw() {
        for locale in [
            "zh-TW",
            "zh-HK",
            "zh-MO",
            "zh-Hant",
            "zh-Hant-TW",
            "zh-hant-hk",
        ] {
            assert_eq!(
                map_locale_to_tray_language(locale),
                "zh-TW",
                "expected {locale} -> zh-TW"
            );
        }
    }

    #[test]
    fn locale_maps_simplified_chinese_variants_to_zh() {
        for locale in ["zh", "zh-CN", "zh-SG", "zh-Hans", "zh-Hans-CN"] {
            assert_eq!(
                map_locale_to_tray_language(locale),
                "zh",
                "expected {locale} -> zh"
            );
        }
    }

    #[test]
    fn locale_maps_japanese_and_english() {
        assert_eq!(map_locale_to_tray_language("tr-TR"), "tr");
        assert_eq!(map_locale_to_tray_language("tr"), "tr");
        assert_eq!(map_locale_to_tray_language("ja-JP"), "ja");
        assert_eq!(map_locale_to_tray_language("ja"), "ja");
        assert_eq!(map_locale_to_tray_language("en-US"), "en");
        assert_eq!(map_locale_to_tray_language("en"), "en");
    }

    #[test]
    fn locale_unknown_falls_back_to_en() {
        // Consistent with the frontend getInitialLanguage: unrecognized languages use English,
        // and only an empty locale uses the default zh.
        for locale in ["de-DE", "fr", "ko-KR"] {
            assert_eq!(
                map_locale_to_tray_language(locale),
                "en",
                "expected {locale} -> en"
            );
        }
        assert_eq!(map_locale_to_tray_language(""), "zh");
    }

    #[test]
    fn mode_names_follow_the_v7_terms_in_every_language() {
        let zh = zh();
        assert_eq!(
            (zh.header_direct, zh.mode_route, zh.mode_stack),
            ("直连", "路由", "聚合")
        );
        assert_eq!(zh.header_failover, "路由 · 故障转移开启中");
        let tw = TrayTexts::from_language("zh-TW");
        assert_eq!((tw.header_direct, tw.mode_stack), ("直連", "聚合"));
        let en = en();
        assert_eq!(
            (en.header_direct, en.mode_route, en.mode_stack),
            ("Direct", "Routing", "Aggregation")
        );
        let ja = TrayTexts::from_language("ja");
        assert_eq!(ja.mode_route, "ルーティング");
        for texts in [zh, tw, en, ja] {
            // The tray doesn't use emoji to express state (colored emoji turn into monochrome
            // outlines in Windows menus).
            for text in [
                texts.almost_out,
                texts.needs_attention,
                texts.official_blocked_suffix,
            ] {
                assert!(text.chars().all(|c| (c as u32) < 0x1F000), "{text}");
            }
        }
    }

    // ─── Quota texts ───

    fn make_quota(tool: &str, success: bool, tiers: Vec<QuotaTier>) -> SubscriptionQuota {
        SubscriptionQuota {
            tool: tool.to_string(),
            credential_status: CredentialStatus::Valid,
            credential_message: None,
            success,
            tiers,
            extra_usage: None,
            reset_credits: None,
            credits_balance: None,
            error: None,
            queried_at: Some(0),
        }
    }

    fn tier(name: &str, utilization: f64) -> QuotaTier {
        QuotaTier {
            name: name.to_string(),
            utilization,
            resets_at: None,
            used_value_usd: None,
            max_value_usd: None,
        }
    }

    fn usage_data(plan_name: Option<&str>, utilization: f64) -> UsageData {
        UsageData {
            plan_name: plan_name.map(String::from),
            extra: None,
            is_valid: Some(true),
            invalid_message: None,
            total: Some(100.0),
            used: Some(utilization),
            remaining: Some(100.0 - utilization),
            unit: Some("%".to_string()),
        }
    }

    fn usage_result(success: bool, data: Vec<UsageData>) -> UsageResult {
        UsageResult {
            success,
            data: if data.is_empty() { None } else { Some(data) },
            error: None,
        }
    }

    fn title(view: Option<QuotaView>) -> Option<(String, bool)> {
        view.as_ref().and_then(quota_title)
    }

    fn sub_title(texts: &TrayTexts, quota: &SubscriptionQuota) -> Option<String> {
        title(format_subscription_quota(texts, quota)).map(|(text, _)| text)
    }

    #[test]
    fn subscription_quota_is_written_as_what_is_left() {
        let quota = make_quota(
            "claude",
            true,
            vec![tier(TIER_FIVE_HOUR, 31.0), tier(TIER_SEVEN_DAY, 95.0)],
        );
        assert_eq!(
            title(format_subscription_quota(&zh(), &quota)),
            Some(("5 小时剩余 69% · 每周剩余 5%".to_string(), true))
        );
        assert_eq!(
            title(format_subscription_quota(&en(), &quota)),
            Some(("5-hour 69% left · Weekly 5% left".to_string(), true))
        );
        let tw = TrayTexts::from_language("zh-TW");
        assert_eq!(
            sub_title(&tw, &quota).as_deref(),
            Some("5 小時剩餘 69% · 每週剩餘 5%")
        );
    }

    #[test]
    fn subscription_quota_is_written_as_what_is_used_when_chosen() {
        let used = |texts: TrayTexts| TrayTexts {
            quota_used: true,
            ..texts
        };
        let quota = make_quota(
            "claude",
            true,
            vec![tier(TIER_FIVE_HOUR, 31.0), tier(TIER_SEVEN_DAY, 95.0)],
        );
        // "快用完" (running low) is still judged by the remaining amount
        assert_eq!(
            title(format_subscription_quota(&used(zh()), &quota)),
            Some(("5 小时已用 31% · 每周已用 95%".to_string(), true))
        );
        // When used up, still write "已用完" (used up)
        assert_eq!(
            sub_title(
                &used(zh()),
                &make_quota("claude", true, vec![tier(TIER_FIVE_HOUR, 100.0)])
            )
            .as_deref(),
            Some("5 小时已用完")
        );
        assert_eq!(
            sub_title(
                &used(en()),
                &make_quota("gemini", true, vec![tier(TIER_GEMINI_PRO, 15.4)])
            )
            .as_deref(),
            Some("Pro 15% used")
        );
    }

    #[test]
    fn almost_out_only_below_twenty_percent_left_and_not_when_used_up() {
        let at = |used: f64| {
            title(format_subscription_quota(
                &zh(),
                &make_quota("claude", true, vec![tier(TIER_FIVE_HOUR, used)]),
            ))
            .unwrap()
        };
        assert_eq!(at(80.0), ("5 小时剩余 20%".to_string(), false));
        assert_eq!(at(85.0), ("5 小时剩余 15%".to_string(), true));
        // When used up, the quota itself reads "已用完" (used up), without adding "快用完" (running
        // low).
        assert_eq!(at(100.0), ("5 小时已用完".to_string(), false));
    }

    #[test]
    fn latin_labels_get_a_space_before_the_chinese_word() {
        let quota = make_quota(
            "gemini",
            true,
            vec![tier(TIER_GEMINI_PRO, 15.0), tier(TIER_GEMINI_FLASH, 42.0)],
        );
        assert_eq!(
            sub_title(&zh(), &quota).as_deref(),
            Some("Pro 剩余 85% · Flash 剩余 58%")
        );
    }

    #[test]
    fn title_writes_every_tier_in_original_order() {
        let quota = make_quota(
            "gemini",
            true,
            vec![
                tier(TIER_GEMINI_PRO, 5.0),
                tier(TIER_GEMINI_FLASH, 42.0),
                tier(TIER_GEMINI_FLASH_LITE, 80.0),
            ],
        );
        assert_eq!(
            sub_title(&en(), &quota).as_deref(),
            Some("Pro 95% left · Flash 58% left · Flash Lite 20% left")
        );
    }

    #[test]
    fn fable_stays_separate_and_weekly_aliases_use_the_highest() {
        let quota = make_quota(
            "claude",
            true,
            vec![
                tier(TIER_FIVE_HOUR, 12.0),
                tier(TIER_SEVEN_DAY_OPUS, 20.0),
                tier(TIER_SEVEN_DAY_SONNET, 95.0),
                tier(TIER_SEVEN_DAY_FABLE, 30.0),
            ],
        );
        let Some(QuotaView::Lines(lines)) = format_subscription_quota(&en(), &quota) else {
            panic!("expected lines");
        };
        let texts: Vec<&str> = lines.iter().map(|line| line.text.as_str()).collect();
        assert_eq!(
            texts,
            ["5-hour 88% left", "Weekly 5% left", "Fable 70% left"]
        );
    }

    #[test]
    fn monthly_and_thirty_day_windows_keep_their_own_words() {
        let codex_free = make_quota("codex", true, vec![tier(TIER_THIRTY_DAY, 85.0)]);
        assert_eq!(
            sub_title(&zh(), &codex_free).as_deref(),
            Some("30 天剩余 15%")
        );
        let volcengine = usage_result(
            true,
            vec![
                usage_data(Some(TIER_FIVE_HOUR), 25.0),
                usage_data(Some(TIER_WEEKLY_LIMIT), 30.0),
                usage_data(Some(TIER_MONTHLY), 42.0),
            ],
        );
        let Some(QuotaView::Lines(lines)) = format_script_result(&zh(), &volcengine) else {
            panic!("expected lines");
        };
        assert_eq!(lines[2].text, "每月剩余 58%");
        assert!(!lines.iter().any(|line| line.text.contains("monthly")));
    }

    #[test]
    fn flattened_subscription_tiers_match_the_subscription_text() {
        let quota = make_quota(
            "claude",
            true,
            vec![tier(TIER_FIVE_HOUR, 12.0), tier(TIER_SEVEN_DAY, 25.0)],
        );
        let result = usage_result(
            true,
            vec![
                usage_data(Some(TIER_FIVE_HOUR), 12.0),
                usage_data(Some(TIER_SEVEN_DAY), 25.0),
            ],
        );
        assert_eq!(
            format_script_result(&en(), &result),
            format_subscription_quota(&en(), &quota)
        );
    }

    #[test]
    fn balance_is_shown_and_never_warns_before_running_out() {
        let balance = |remaining: f64, total: Option<f64>| UsageData {
            plan_name: Some("CNY".to_string()),
            extra: None,
            is_valid: Some(true),
            invalid_message: None,
            total,
            used: None,
            remaining: Some(remaining),
            unit: Some("CNY".to_string()),
        };
        let one = |data| title(format_script_result(&zh(), &usage_result(true, vec![data])));
        assert_eq!(
            one(balance(82.1, None)),
            Some(("余额 82.10 CNY".to_string(), false))
        );
        assert_eq!(
            one(balance(5.0, Some(100.0))),
            Some(("余额 5.00 CNY".to_string(), false))
        );
        assert_eq!(
            one(balance(0.0, Some(100.0))),
            Some(("余额已用完".to_string(), false))
        );
    }

    #[test]
    fn copilot_premium_requests_use_the_card_word() {
        let data = UsageData {
            plan_name: Some("copilot_pro".to_string()),
            extra: Some("Reset: 2026-11-01".to_string()),
            is_valid: Some(true),
            invalid_message: None,
            total: Some(300.0),
            used: Some(120.0),
            remaining: Some(180.0),
            unit: Some(COPILOT_UNIT_PREMIUM.to_string()),
        };
        assert_eq!(
            title(format_script_result(&zh(), &usage_result(true, vec![data]))),
            Some(("高级请求剩余 60%".to_string(), false))
        );
    }

    #[test]
    fn expired_plan_and_failed_queries() {
        let mut expired = usage_data(None, 10.0);
        expired.is_valid = Some(false);
        assert_eq!(
            title(format_script_result(
                &zh(),
                &usage_result(true, vec![expired])
            )),
            Some(("套餐已过期".to_string(), false))
        );

        let failed = format_script_result(&zh(), &usage_result(false, vec![]));
        assert_eq!(failed, Some(QuotaView::Failed(QuotaFailure::Other)));
        // When a query fails, the title has no quota and the reason is written in the submenu.
        assert_eq!(title(failed.clone()), None);
        assert_eq!(
            quota_note(&zh(), &failed.unwrap(), now()).as_deref(),
            Some("额度没查到")
        );

        let login =
            SubscriptionQuota::error("claude", CredentialStatus::Expired, "expired".to_string());
        let view = format_subscription_quota(&zh(), &login).unwrap();
        assert_eq!(
            quota_note(&zh(), &view, now()).as_deref(),
            Some("额度没查到：登录已过期")
        );
        let pending = SubscriptionQuota::error(
            "claude",
            CredentialStatus::RefreshPending,
            "pending".to_string(),
        );
        let view = format_subscription_quota(&zh(), &pending).unwrap();
        assert_eq!(
            quota_note(&zh(), &view, now()).as_deref(),
            Some("额度没查到：令牌待刷新")
        );
        // Say nothing when there are no credentials.
        let missing =
            SubscriptionQuota::error("claude", CredentialStatus::NotFound, "missing".to_string());
        assert_eq!(format_subscription_quota(&zh(), &missing), None);
    }

    #[test]
    fn unknown_tiers_alone_show_nothing() {
        let quota = make_quota("claude", true, vec![tier("one_hour", 80.0)]);
        assert_eq!(format_subscription_quota(&en(), &quota), None);
    }

    #[test]
    fn reset_note_appears_only_when_running_out() {
        let later = (now() + chrono::Duration::days(3)).to_rfc3339();
        let mut weekly = tier(TIER_SEVEN_DAY, 95.0);
        weekly.resets_at = Some(later.clone());
        let quota = make_quota("claude", true, vec![tier(TIER_FIVE_HOUR, 10.0), weekly]);
        let view = format_subscription_quota(&zh(), &quota).unwrap();
        let note = quota_note(&zh(), &view, now()).expect("note");
        assert!(note.starts_with("每周额度 "), "{note}");
        assert!(note.ends_with("日重置"), "{note}");
        let en_view = format_subscription_quota(&en(), &quota).unwrap();
        let en_note = quota_note(&en(), &en_view, now()).unwrap();
        assert!(en_note.starts_with("Weekly quota resets "), "{en_note}");

        let mut calm = tier(TIER_SEVEN_DAY, 50.0);
        calm.resets_at = Some(later);
        let calm = format_subscription_quota(&zh(), &make_quota("claude", true, vec![calm]));
        assert_eq!(quota_note(&zh(), &calm.unwrap(), now()), None);
    }

    // ─── 🔴 #7267: managed Codex account cards get quota by account ───

    fn codex_provider(account_id: Option<&str>, enabled: Option<bool>) -> Provider {
        serde_json::from_value(serde_json::json!({
            "id": "managed-codex",
            "name": "Managed Codex",
            "settingsConfig": {"auth": {}, "config": ""},
            "category": "official",
            "meta": {
                "authBinding": account_id.map(|id| serde_json::json!({
                    "source": "managed_account",
                    "authProvider": "codex_oauth",
                    "accountId": id
                })),
                "usage_script": enabled.map(|enabled| serde_json::json!({
                    "enabled": enabled,
                    "language": "javascript",
                    "code": "",
                    "templateType": "official_subscription"
                }))
            }
        }))
        .unwrap()
    }

    #[test]
    fn managed_codex_quota_stays_out_of_the_app_wide_tray_cache() {
        let provider = |id| codex_provider(id, Some(true));
        assert!(!provider_uses_official_subscription(&provider(Some(
            "account-1"
        ))));
        assert!(provider_uses_official_subscription(&provider(None)));
    }

    #[test]
    fn managed_codex_tray_refresh_respects_binding_and_usage_toggle() {
        for enabled in [Some(true), None] {
            let provider = codex_provider(Some("account-1"), enabled);
            assert_eq!(
                tray_usage_source(&AppType::Codex, &provider),
                Some(TrayUsageSource::ManagedCodex("account-1".to_string()))
            );
        }
        let disabled = codex_provider(Some("account-1"), Some(false));
        assert_eq!(tray_usage_source(&AppType::Codex, &disabled), None);

        let mut fixed = codex_provider(Some("account-1"), Some(true));
        fixed.id = crate::database::CODEX_OFFICIAL_PROVIDER_ID.to_string();
        assert_eq!(
            tray_usage_source(&AppType::Codex, &fixed),
            Some(TrayUsageSource::ManagedCodex("account-1".to_string()))
        );
        assert_eq!(
            tray_usage_source(&AppType::Codex, &codex_provider(None, Some(true))),
            Some(TrayUsageSource::Subscription)
        );
        let mut legacy = codex_provider(Some(" account-1 "), None);
        legacy.category = None;
        assert_eq!(
            tray_usage_source(&AppType::Codex, &legacy),
            Some(TrayUsageSource::ManagedCodex("account-1".to_string()))
        );
    }

    #[test]
    fn managed_codex_tray_uses_bound_account_after_switch_or_rebind() {
        let cache = UsageCache::new();
        let texts = en();
        let first = codex_provider(Some("account-1"), Some(true));
        let mut second = codex_provider(Some("account-2"), Some(true));
        second.id = "second-provider".to_string();
        let label = |provider: &Provider| {
            title(usage_view(
                &cache,
                &texts,
                &AppType::Codex,
                provider,
                &provider.id,
            ))
            .map(|(text, _)| text)
        };
        cache.put_subscription(
            AppType::Codex,
            make_quota("codex", true, vec![tier(TIER_FIVE_HOUR, 99.0)]),
        );
        cache.put_script(
            AppType::Codex,
            first.id.clone(),
            usage_result(true, vec![usage_data(Some(TIER_FIVE_HOUR), 99.0)]),
        );
        // Neither CLI nor stale provider-scoped data may fill an account miss.
        assert_eq!(label(&first), None);
        cache.put_codex_oauth(
            "account-1".to_string(),
            make_quota("codex_oauth", true, vec![tier(TIER_FIVE_HOUR, 12.0)]),
        );
        assert_eq!(label(&first).as_deref(), Some("5-hour 88% left"));
        assert_eq!(label(&second), None);
        cache.put_codex_oauth(
            "account-2".to_string(),
            make_quota("codex_oauth", true, vec![tier(TIER_FIVE_HOUR, 25.0)]),
        );
        assert_eq!(label(&second).as_deref(), Some("5-hour 75% left"));
        // Rebinding the same provider must select the new account's snapshot.
        second.id = first.id.clone();
        assert_eq!(label(&second).as_deref(), Some("5-hour 75% left"));
        // A late response for the previous account cannot overwrite this label.
        cache.put_codex_oauth(
            "account-1".to_string(),
            make_quota("codex_oauth", true, vec![tier(TIER_FIVE_HOUR, 40.0)]),
        );
        assert_eq!(label(&second).as_deref(), Some("5-hour 75% left"));
        assert_eq!(label(&first).as_deref(), Some("5-hour 60% left"));

        let disabled = codex_provider(Some("account-2"), Some(false));
        assert_eq!(label(&disabled), None);
        assert_eq!(label(&second).as_deref(), Some("5-hour 75% left"));
        cache.put_codex_oauth(
            "account-2".to_string(),
            SubscriptionQuota::error(
                "codex_oauth",
                CredentialStatus::Expired,
                "expired".to_string(),
            ),
        );
        assert_eq!(label(&second), None);
        assert_eq!(
            usage_view(&cache, &texts, &AppType::Codex, &second, &second.id),
            Some(QuotaView::Failed(QuotaFailure::LoginExpired))
        );
        assert_eq!(label(&first).as_deref(), Some("5-hour 60% left"));
    }

    #[test]
    fn native_codex_tray_still_uses_cli_subscription() {
        let cache = UsageCache::new();
        let mut native = codex_provider(None, Some(true));
        native.id = crate::database::CODEX_OFFICIAL_PROVIDER_ID.to_string();
        cache.put_codex_oauth(
            "account-1".to_string(),
            make_quota("codex_oauth", true, vec![tier(TIER_FIVE_HOUR, 12.0)]),
        );
        cache.put_subscription(
            AppType::Codex,
            make_quota("codex", true, vec![tier(TIER_FIVE_HOUR, 25.0)]),
        );
        assert_eq!(
            title(usage_view(
                &cache,
                &en(),
                &AppType::Codex,
                &native,
                &native.id
            ))
            .map(|(text, _)| text)
            .as_deref(),
            Some("5-hour 75% left")
        );
    }

    #[test]
    fn cli_subscription_tray_reads_the_cache_the_card_writes() {
        let cache = UsageCache::new();
        let native = codex_provider(None, Some(true));
        assert_eq!(
            tray_usage_source(&AppType::Claude, &native),
            Some(TrayUsageSource::Subscription)
        );
        let view = || usage_view(&cache, &en(), &AppType::Claude, &native, &native.id);

        // Same-provider results in the script cache must not override the subscription cache.
        cache.put_script(
            AppType::Claude,
            native.id.clone(),
            usage_result(true, vec![usage_data(Some(TIER_FIVE_HOUR), 99.0)]),
        );
        assert_eq!(view(), None);
        cache.put_subscription(
            AppType::Claude,
            SubscriptionQuota::error(
                "claude",
                CredentialStatus::RefreshPending,
                "pending".to_string(),
            ),
        );
        assert_eq!(
            view(),
            Some(QuotaView::Failed(QuotaFailure::TokenRefreshPending))
        );
        cache.put_subscription(
            AppType::Claude,
            make_quota("claude", true, vec![tier(TIER_FIVE_HOUR, 25.0)]),
        );
        assert_eq!(
            title(view()).map(|(text, _)| text).as_deref(),
            Some("5-hour 75% left")
        );

        // The quota of xAI OAuth belongs to the bound SuperGrok account: it still goes through
        // the script path and doesn't reuse the app-level subscription cache either.
        let mut xai = codex_provider(None, Some(true));
        xai.meta.as_mut().unwrap().provider_type = Some("xai_oauth".to_string());
        assert_eq!(
            tray_usage_source(&AppType::Claude, &xai),
            Some(TrayUsageSource::Script)
        );
        assert_eq!(
            title(usage_view(&cache, &en(), &AppType::Claude, &xai, "xai")),
            None
        );
    }

    // ─── "Needs routing" check (compare with the frontend providerNeedsRouting) ───

    fn provider(meta: serde_json::Value, settings: serde_json::Value) -> Provider {
        serde_json::from_value(serde_json::json!({
            "id": "p1",
            "name": "P1",
            "settingsConfig": settings,
            "meta": meta,
        }))
        .unwrap()
    }

    #[test]
    fn needs_routing_mirrors_the_frontend_rule() {
        let plain = provider(serde_json::json!({}), serde_json::json!({}));
        for app in TRAY_APPS {
            assert!(!provider_needs_routing(&app, &plain), "{app:?}");
        }

        let copilot = provider(
            serde_json::json!({"providerType": "github_copilot"}),
            serde_json::json!({}),
        );
        for app in [
            AppType::Claude,
            AppType::ClaudeDesktop,
            AppType::Codex,
            AppType::GrokBuild,
        ] {
            assert!(provider_needs_routing(&app, &copilot), "{app:?}");
        }
        assert!(!provider_needs_routing(&AppType::Gemini, &copilot));

        let openai_chat = provider(
            serde_json::json!({"apiFormat": "openai_chat"}),
            serde_json::json!({}),
        );
        assert!(provider_needs_routing(&AppType::Claude, &openai_chat));
        assert!(provider_needs_routing(&AppType::Codex, &openai_chat));
        let anthropic = provider(
            serde_json::json!({"apiFormat": "anthropic"}),
            serde_json::json!({}),
        );
        assert!(!provider_needs_routing(&AppType::Claude, &anthropic));
        assert!(provider_needs_routing(&AppType::Codex, &anthropic));
        let full_url = provider(
            serde_json::json!({"isFullUrl": true}),
            serde_json::json!({}),
        );
        assert!(provider_needs_routing(&AppType::Claude, &full_url));

        let codex_config = |wire_api: &str| {
            serde_json::json!({
                "auth": {"OPENAI_API_KEY": "sk"},
                "config": format!(
                    "model_provider = \"x\"\n[model_providers.x]\nbase_url = \"https://x.example/v1\"\nwire_api = \"{wire_api}\"\n"
                )
            })
        };
        let chat_wire = provider(serde_json::json!({}), codex_config("chat"));
        assert!(provider_needs_routing(&AppType::Codex, &chat_wire));
        let responses_wire = provider(serde_json::json!({}), codex_config("responses"));
        assert!(!provider_needs_routing(&AppType::Codex, &responses_wire));

        let desktop_mapping = provider(
            serde_json::json!({"claudeDesktopMode": "proxy"}),
            serde_json::json!({}),
        );
        assert!(provider_needs_routing(
            &AppType::ClaudeDesktop,
            &desktop_mapping
        ));

        // Official cards never count.
        let mut official = copilot.clone();
        official.category = Some("official".to_string());
        assert!(!provider_needs_routing(&AppType::Claude, &official));
    }

    #[test]
    fn codex_wire_api_falls_back_to_a_single_assignment_when_toml_is_broken() {
        assert_eq!(
            codex_wire_api("wire_api = \"chat\"\nbroken = [").as_deref(),
            Some("chat")
        );
        assert_eq!(
            codex_wire_api("wire_api = \"chat\"\nwire_api = \"responses\"\nx = ["),
            None
        );
    }

    // ─── Menu model ───

    fn entry(id: &str, name: &str) -> ProviderEntry {
        ProviderEntry {
            id: id.to_string(),
            name: name.to_string(),
            hint: None,
            needs_routing: false,
            official: false,
            blocked_from_routing: false,
        }
    }

    fn snapshot(app: AppType, mode: TrayMode, providers: Vec<ProviderEntry>) -> AppSnapshot {
        AppSnapshot {
            app,
            mode,
            current_id: providers.first().map(|p| p.id.clone()),
            providers,
            queue: Vec::new(),
            stack_members: Vec::new(),
            quota: None,
            service_down: false,
            needs_attention: false,
            profiles: None,
        }
    }

    fn model(problems: &[TrayProblem], apps: &[AppSnapshot]) -> Vec<TrayEntry> {
        let status = MenuStatus {
            problems: problems.to_vec(),
            ..Default::default()
        };
        build_menu_model(&zh(), &status, apps, false, now())
    }

    fn text_of(entry: &TrayEntry) -> String {
        match entry {
            TrayEntry::Item { text, .. }
            | TrayEntry::Check { text, .. }
            | TrayEntry::Submenu { text, .. } => text.clone(),
            TrayEntry::Separator => "---".to_string(),
        }
    }

    fn texts_of(entries: &[TrayEntry]) -> Vec<String> {
        entries.iter().map(text_of).collect()
    }

    fn children_of(menu: &[TrayEntry], app: &AppType) -> Vec<TrayEntry> {
        menu.iter()
            .find_map(|entry| match entry {
                TrayEntry::Submenu {
                    app: Some(a),
                    children,
                    ..
                } if a == app => Some(children.clone()),
                _ => None,
            })
            .expect("submenu")
    }

    #[test]
    fn top_level_order_is_open_apps_lightweight_website_quit() {
        let apps = [
            snapshot(
                AppType::Claude,
                TrayMode::Direct,
                vec![entry("kimi", "Kimi For Coding")],
            ),
            snapshot(AppType::GrokBuild, TrayMode::Direct, vec![]),
        ];
        let menu = model(&[], &apps);
        assert_eq!(
            texts_of(&menu),
            [
                "打开 MultiClaude",
                "---",
                "Claude Code · Kimi For Coding",
                "Grok Build · 添加供应商…",
                "---",
                "轻量模式",
                "---",
                "打开官方网站",
                "退出 MultiClaude",
            ]
        );
        assert!(matches!(&menu[3], TrayEntry::Item { id, .. } if id == "nav:add:grokbuild"));
        assert!(matches!(&menu[8], TrayEntry::Item { id, .. } if id == "quit"));
    }

    #[test]
    fn direct_submenu_sends_needs_routing_providers_to_the_app_page() {
        let mut copilot = entry("copilot", "GitHub Copilot");
        copilot.needs_routing = true;
        let app = snapshot(
            AppType::Claude,
            TrayMode::Direct,
            vec![entry("kimi", "Kimi For Coding"), copilot],
        );
        let children = children_of(&model(&[], &[app]), &AppType::Claude);
        assert_eq!(
            texts_of(&children),
            [
                "直连",
                "Kimi For Coding",
                "GitHub Copilot（需要路由）…",
                "---",
                "打开 Claude Code 页面"
            ]
        );
        assert!(matches!(
            &children[0],
            TrayEntry::Item { enabled: false, .. }
        ));
        assert!(matches!(
            &children[1],
            TrayEntry::Check { id, checked: true, enabled: true, .. } if id == "prov:claude:kimi"
        ));
        assert!(matches!(
            &children[2],
            TrayEntry::Item { id, enabled: true, .. } if id == "nav:needs:claude:copilot"
        ));
        assert!(matches!(&children[4], TrayEntry::Item { id, .. } if id == "nav:app:claude"));
    }

    #[test]
    fn route_submenu_disables_official_plans_with_the_reason() {
        let mut official = entry("xai", "xAI Official");
        official.official = true;
        official.blocked_from_routing = true;
        let app = snapshot(
            AppType::GrokBuild,
            TrayMode::Route,
            vec![entry("or", "OpenRouter"), official],
        );
        let menu = model(&[], &[app]);
        assert_eq!(text_of(&menu[2]), "Grok Build · 路由 · OpenRouter");
        let children = children_of(&menu, &AppType::GrokBuild);
        assert_eq!(text_of(&children[0]), "路由");
        assert!(
            matches!(&children[2], TrayEntry::Item { enabled: false, text, .. }
            if text == "xAI Official（官方订阅不经过路由）")
        );
    }

    #[test]
    fn failover_submenu_is_read_only_and_lists_only_the_queue() {
        let mut app = snapshot(
            AppType::Claude,
            TrayMode::Failover,
            vec![
                entry("a", "DeepSeek"),
                entry("b", "智谱 GLM Coding Plan"),
                entry("c", "OpenRouter"),
            ],
        );
        app.queue = vec!["a".to_string(), "b".to_string()];
        let children = children_of(&model(&[], &[app]), &AppType::Claude);
        assert_eq!(
            texts_of(&children),
            [
                "路由 · 故障转移开启中",
                "按队列自动选择，要调整请到应用页",
                "1. DeepSeek",
                "2. 智谱 GLM Coding Plan",
                "---",
                "打开 Claude Code 页面"
            ]
        );
        for row in &children[1..4] {
            assert!(
                matches!(
                    row,
                    TrayEntry::Item { enabled: false, .. }
                        | TrayEntry::Check { enabled: false, .. }
                ),
                "{row:?}"
            );
        }
        assert!(matches!(
            &children[2],
            TrayEntry::Check { checked: true, .. }
        ));
    }

    #[test]
    fn stack_submenu_lists_members_and_the_codex_official_card() {
        let mut official = entry("official", "OpenAI Official");
        official.official = true;
        let mut app = snapshot(
            AppType::Codex,
            TrayMode::Stack,
            vec![
                entry("deepseek", "DeepSeek"),
                entry("kimi", "Kimi For Coding"),
                entry("other", "Not In Stack"),
                official,
            ],
        );
        app.stack_members = vec!["deepseek".to_string(), "kimi".to_string()];
        let menu = model(&[], &[app]);
        assert_eq!(text_of(&menu[2]), "Codex · 聚合 · DeepSeek");
        let children = children_of(&menu, &AppType::Codex);
        assert_eq!(
            texts_of(&children),
            [
                "聚合 · 默认 DeepSeek",
                "DeepSeek",
                "Kimi For Coding",
                "OpenAI Official",
                "---",
                "打开 Codex 页面"
            ]
        );
    }

    #[test]
    fn desktop_submenu_marks_mapping_cards_without_a_mode_header() {
        let mut mapping = entry("kimi", "Kimi For Coding");
        mapping.needs_routing = true;
        let app = snapshot(
            AppType::ClaudeDesktop,
            TrayMode::Desktop,
            vec![mapping, entry("official", "Claude Desktop Official")],
        );
        let menu = model(&[], &[app]);
        assert_eq!(
            text_of(&menu[2]),
            "Claude Desktop · 模型映射 · Kimi For Coding"
        );
        let children = children_of(&menu, &AppType::ClaudeDesktop);
        assert_eq!(
            texts_of(&children),
            [
                "Kimi For Coding · 模型映射",
                "Claude Desktop Official",
                "---",
                "打开 Claude Desktop 页面"
            ]
        );
        assert!(
            matches!(&children[0], TrayEntry::Check { id, .. } if id == "prov:claude-desktop:kimi")
        );
    }

    #[test]
    fn service_down_shows_the_problem_row_and_needs_attention_instead_of_quota() {
        let mut mapping = entry("kimi", "Kimi For Coding");
        mapping.needs_routing = true;
        let mut desktop = snapshot(AppType::ClaudeDesktop, TrayMode::Desktop, vec![mapping]);
        desktop.service_down = true;
        desktop.quota = Some(QuotaView::Lines(vec![tier_line(
            &zh(),
            zh().tier_weekly,
            20.0,
            None,
        )]));
        let mut apps = [desktop];
        let problems = [TrayProblem::ServiceDown { port: 15721 }];
        mark_attention(&mut apps, &problems);
        let menu = model(&problems, &apps);
        assert_eq!(text_of(&menu[0]), "路由服务没在运行（端口 15721）");
        assert!(
            matches!(&menu[0], TrayEntry::Item { id, enabled: true, .. } if id == "nav:settings:routing")
        );
        assert_eq!(text_of(&menu[1]), "---");
        assert_eq!(text_of(&menu[2]), "打开 MultiClaude");
        assert_eq!(
            text_of(&menu[4]),
            "Claude Desktop · 模型映射 · Kimi For Coding · 需要处理"
        );
        let children = children_of(&menu, &AppType::ClaudeDesktop);
        assert_eq!(
            text_of(&children[0]),
            "路由服务没在运行，Kimi For Coding 暂时不可用"
        );
    }

    #[test]
    fn problem_area_keeps_two_rows_then_says_how_many_more() {
        let problems = [
            TrayProblem::ServiceDown { port: 15721 },
            TrayProblem::AttachFailed {
                app: AppType::Claude,
                stack: false,
            },
            TrayProblem::SwitchFailed {
                app: AppType::Codex,
                reason: "config.toml 格式有误".to_string(),
            },
        ];
        let menu = model(&problems, &[]);
        assert_eq!(
            texts_of(&menu[..4]),
            [
                "路由服务没在运行（端口 15721）",
                "Claude Code：上次的路由没能接上，已回到直连",
                "还有 1 个问题，打开 MultiClaude 查看",
                "---"
            ]
        );
        let switch = model(&problems[2..], &[]);
        assert_eq!(
            text_of(&switch[0]),
            "Codex 没切换成功：config.toml 格式有误"
        );
        assert!(matches!(&switch[0], TrayEntry::Item { id, .. } if id == "nav:app:codex:failed"));
    }

    #[test]
    fn quota_title_and_almost_out_suffix_on_the_app_row() {
        let mut app = snapshot(
            AppType::Claude,
            TrayMode::Direct,
            vec![entry("official", "Claude Official")],
        );
        let quota = make_quota(
            "claude",
            true,
            vec![tier(TIER_FIVE_HOUR, 31.0), tier(TIER_SEVEN_DAY, 95.0)],
        );
        app.quota = format_subscription_quota(&zh(), &quota);
        assert_eq!(
            app_row_title(&zh(), &app),
            "Claude Code · Claude Official · 5 小时剩余 69% · 每周剩余 5% · 快用完"
        );
    }

    #[test]
    fn app_row_title_writes_every_tier_including_the_roomy_five_hour_one() {
        // #8011: of the three Volcengine tiers, the 5-hour one has the most remaining, so when
        // only the two tiers with the least remaining were kept it was always squeezed out.
        let mut app = snapshot(
            AppType::Claude,
            TrayMode::Direct,
            vec![entry("volc", "火山方舟")],
        );
        let volcengine = usage_result(
            true,
            vec![
                usage_data(Some(TIER_FIVE_HOUR), 10.0),
                usage_data(Some(TIER_WEEKLY_LIMIT), 60.0),
                usage_data(Some(TIER_MONTHLY), 70.0),
            ],
        );
        app.quota = format_script_result(&zh(), &volcengine);
        assert_eq!(
            app_row_title(&zh(), &app),
            "Claude Code · 火山方舟 · 5 小时剩余 90% · 每周剩余 40% · 每月剩余 30%"
        );
    }

    #[test]
    fn projects_live_inside_the_app_submenu() {
        let mut app = snapshot(
            AppType::Codex,
            TrayMode::Direct,
            vec![entry("deepseek", "DeepSeek")],
        );
        app.profiles = Some(ProfileSection {
            scope: "codex",
            items: vec![
                ("p1".to_string(), "个人项目".to_string()),
                ("p2".to_string(), "公司项目".to_string()),
            ],
            current: Some("p2".to_string()),
        });
        let children = children_of(&model(&[], &[app]), &AppType::Codex);
        assert_eq!(
            texts_of(&children),
            [
                "直连",
                "DeepSeek",
                "---",
                "项目",
                "不使用项目",
                "个人项目",
                "公司项目",
                "---",
                "打开 Codex 页面"
            ]
        );
        assert!(
            matches!(&children[4], TrayEntry::Check { id, checked: false, .. } if id == "profile_none_codex")
        );
        assert!(
            matches!(&children[6], TrayEntry::Check { id, checked: true, .. } if id == "profile_codex_p2")
        );
    }

    #[test]
    fn long_and_duplicate_names_stay_readable() {
        let long = "An Extremely Long Provider Name That Keeps Going On";
        let mut first = entry("a", "OpenAI Official");
        first.hint = Some("me@example.com".to_string());
        let second = entry("b", "OpenAI Official");
        let third = entry("c", long);
        let names = display_names(&[&first, &second, &third]);
        assert_eq!(names[0], "OpenAI Official · me@example.com");
        assert_eq!(names[1], "OpenAI Official #2");
        assert_eq!(names[2].chars().count(), MAX_NAME_CHARS);
        assert!(names[2].ends_with('…'));
    }

    #[test]
    fn lightweight_mode_is_a_check_item() {
        let menu = build_menu_model(&en(), &MenuStatus::default(), &[], true, now());
        assert!(menu.iter().any(|entry| matches!(entry,
            TrayEntry::Check { id, checked: true, text, .. }
                if id == "lightweight_mode" && text == "Lightweight mode")));
    }

    #[test]
    fn stack_header_falls_back_to_the_generic_word_without_a_default() {
        let mut app = snapshot(
            AppType::Claude,
            TrayMode::Stack,
            vec![entry("deepseek", "DeepSeek")],
        );
        app.current_id = None;
        app.stack_members = vec!["deepseek".to_string()];
        let children = children_of(&model(&[], &[app.clone()]), &AppType::Claude);
        assert_eq!(text_of(&children[0]), "聚合 · 默认供应商");
        app.current_id = Some("deepseek".to_string());
        let menu = build_menu_model(&en(), &MenuStatus::default(), &[app], false, now());
        let children = children_of(&menu, &AppType::Claude);
        assert_eq!(text_of(&children[0]), "Aggregation · Default: DeepSeek");
    }

    #[test]
    fn quit_says_the_routing_service_stops_only_while_it_is_in_use() {
        let quit_text = |texts: &TrayTexts, routing: bool| {
            let status = MenuStatus {
                routing_in_use: routing,
                ..Default::default()
            };
            let menu = build_menu_model(texts, &status, &[], false, now());
            match menu.last() {
                Some(TrayEntry::Item { id, text, .. }) if id == "quit" => text.clone(),
                other => panic!("last entry is not quit: {other:?}"),
            }
        };
        assert_eq!(quit_text(&zh(), false), "退出 MultiClaude");
        assert_eq!(quit_text(&zh(), true), "退出 MultiClaude（路由服务会停止）");
        assert_eq!(
            quit_text(&en(), true),
            "Quit MultiClaude (stops the routing service)"
        );
        for language in ["zh", "zh-TW", "en", "ja", "tr"] {
            let texts = TrayTexts::from_language(language);
            assert_ne!(texts.quit, texts.quit_stops_routing, "{language}");
            assert!(
                texts.quit_stops_routing.starts_with(texts.quit),
                "{language}"
            );
            assert!(texts.header_stack_default.contains("{name}"), "{language}");
            assert!(texts.tooltip_problem.contains("{problem}"), "{language}");
            for template in [
                texts.feedback_switched,
                texts.feedback_stack_default,
                texts.feedback_profile,
            ] {
                assert!(
                    template.contains("{app}") && template.contains("{name}"),
                    "{language}: {template}"
                );
            }
        }
    }

    #[test]
    fn tooltip_names_the_first_problem_and_is_plain_otherwise() {
        assert_eq!(tray_tooltip(&zh(), &[]), "MultiClaude");
        let problems = [
            TrayProblem::ServiceDown { port: 15721 },
            TrayProblem::SwitchFailed {
                app: AppType::Codex,
                reason: "boom".to_string(),
            },
        ];
        assert_eq!(
            tray_tooltip(&zh(), &problems),
            "MultiClaude · 需要处理：路由服务没在运行（端口 15721）"
        );
        let long = [TrayProblem::SwitchFailed {
            app: AppType::Codex,
            reason: "x".repeat(500),
        }];
        assert!(tray_tooltip(&en(), &long).chars().count() <= MAX_TOOLTIP_CHARS);
    }

    #[test]
    fn problem_dot_sits_bottom_right_with_a_clear_ring() {
        let size = 72u32;
        let pixel = |image: &Image<'_>, x: u32, y: u32| {
            let i = ((y * size + x) * 4) as usize;
            image.rgba()[i..i + 4].to_vec()
        };
        // The whole image is opaque white, to make it easy to see where it was cut out and where
        // the dot was drawn.
        let base = Image::new_owned(vec![255; (size * size * 4) as usize], size, size);

        let colored = icon_with_problem_dot(&base, false);
        let dot_center = size - (size as f32 * DOT_RING_RADIUS) as u32;
        assert_eq!(
            pixel(&colored, dot_center, dot_center),
            vec![0xF7, 0x63, 0x0C, 255]
        );
        // It is transparent between the dot and the ring.
        let ring = dot_center - (size as f32 * (DOT_RADIUS + DOT_RING_RADIUS) / 2.0) as u32;
        assert_eq!(pixel(&colored, ring, dot_center)[3], 0);
        // The top left corner is unchanged.
        assert_eq!(pixel(&colored, 2, 2), vec![255, 255, 255, 255]);

        let template = icon_with_problem_dot(&base, true);
        assert_eq!(pixel(&template, dot_center, dot_center), vec![0, 0, 0, 255]);
        assert_eq!(pixel(&template, 2, 2), vec![255, 255, 255, 255]);

        // Images whose size doesn't match are returned as is, without going out of bounds.
        let broken = Image::new_owned(vec![1, 2, 3], 4, 4);
        assert_eq!(icon_with_problem_dot(&broken, false).rgba(), &[1, 2, 3]);
    }

    #[test]
    fn feedback_only_for_switches_that_need_a_client_restart() {
        let name = || "DeepSeek".to_string();
        for app in [AppType::Codex, AppType::Gemini, AppType::GrokBuild] {
            assert_eq!(
                switch_feedback(&app, TrayMode::Direct, name()),
                Some(TrayFeedback::Switched {
                    app: app.clone(),
                    name: name()
                })
            );
            // Switching providers under routing / failover takes effect immediately.
            assert_eq!(switch_feedback(&app, TrayMode::Route, name()), None);
            assert_eq!(switch_feedback(&app, TrayMode::Failover, name()), None);
        }
        assert_eq!(
            switch_feedback(&AppType::Claude, TrayMode::Direct, name()),
            None
        );
        assert!(matches!(
            switch_feedback(&AppType::ClaudeDesktop, TrayMode::Desktop, name()),
            Some(TrayFeedback::Switched { .. })
        ));
        for app in [AppType::Claude, AppType::Codex] {
            assert!(matches!(
                switch_feedback(&app, TrayMode::Stack, name()),
                Some(TrayFeedback::StackDefault { .. })
            ));
        }
    }

    #[test]
    fn feedback_row_is_a_grey_line_after_the_problems() {
        let status = MenuStatus {
            problems: vec![TrayProblem::ServiceDown { port: 15721 }],
            feedback: Some(TrayFeedback::Switched {
                app: AppType::Codex,
                name: "DeepSeek".to_string(),
            }),
            routing_in_use: false,
        };
        let menu = build_menu_model(&zh(), &status, &[], false, now());
        assert_eq!(
            texts_of(&menu[..4]),
            [
                "路由服务没在运行（端口 15721）",
                "Codex 已切换到 DeepSeek，重启 Codex 后生效",
                "---",
                "打开 MultiClaude",
            ]
        );
        assert!(matches!(&menu[1], TrayEntry::Item { enabled: false, .. }));

        let only_feedback = MenuStatus {
            feedback: Some(TrayFeedback::StackDefault {
                app: AppType::Codex,
                name: "Kimi For Coding".to_string(),
            }),
            ..Default::default()
        };
        let menu = build_menu_model(&zh(), &only_feedback, &[], false, now());
        assert_eq!(
            texts_of(&menu[..3]),
            [
                "Codex 的默认供应商改为 Kimi For Coding，重启 Codex 后生效",
                "---",
                "打开 MultiClaude",
            ]
        );
        assert_eq!(
            feedback_text(
                &zh(),
                &TrayFeedback::ProfileApplied {
                    app: AppType::Claude,
                    name: "公司项目".to_string()
                }
            ),
            "已把项目「公司项目」用到 Claude Code"
        );
        assert_eq!(
            feedback_text(
                &en(),
                &TrayFeedback::Switched {
                    app: AppType::ClaudeDesktop,
                    name: "DeepSeek".to_string()
                }
            ),
            "Claude Desktop switched to DeepSeek. Restart Claude Desktop to apply"
        );
    }

    #[test]
    fn feedback_goes_away_after_the_menu_showed_it_or_two_minutes() {
        let record = |at: std::time::Instant| {
            *lock(&FEEDBACK) = Some(FeedbackRecord {
                feedback: TrayFeedback::Switched {
                    app: AppType::Codex,
                    name: "DeepSeek".to_string(),
                },
                at,
                seen: false,
            });
        };
        record(std::time::Instant::now());
        assert!(current_feedback().is_some());
        // Middle click does not pop up the menu; right click popping up the menu = already shown
        // in this menu.
        note_tray_click(tauri::tray::MouseButton::Middle);
        assert!(current_feedback().is_some());
        note_tray_click(tauri::tray::MouseButton::Right);
        assert!(current_feedback().is_none());
        assert!(lock(&FEEDBACK).is_none());

        if let Some(at) = std::time::Instant::now().checked_sub(FEEDBACK_TTL) {
            record(at);
            assert!(current_feedback().is_none());
        }
    }

    // ─── Tray → main UI ───

    #[test]
    fn nav_ids_parse_into_navigation_requests() {
        assert_eq!(
            parse_nav_id("nav:needs:claude:pkg:with:colons"),
            Some(TrayNavigation {
                app: Some("claude".to_string()),
                intent: Some("needsRoute".to_string()),
                provider_id: Some("pkg:with:colons".to_string()),
                ..Default::default()
            })
        );
        assert_eq!(
            parse_nav_id("nav:app:claude-desktop:quota"),
            Some(TrayNavigation {
                app: Some("claude-desktop".to_string()),
                ..Default::default()
            })
        );
        assert_eq!(
            parse_nav_id("nav:add:grokbuild"),
            Some(TrayNavigation {
                app: Some("grokbuild".to_string()),
                intent: Some("add".to_string()),
                ..Default::default()
            })
        );
        assert_eq!(
            parse_nav_id("nav:settings:routing"),
            Some(TrayNavigation {
                section: Some("routing".to_string()),
                ..Default::default()
            })
        );
        assert_eq!(parse_nav_id("nav:main"), Some(TrayNavigation::default()));
        assert_eq!(parse_nav_id("nav:needs:claude"), None);
        assert_eq!(parse_nav_id("nav:app:nope"), None);
        assert_eq!(parse_nav_id("prov:claude:x"), None);
        let json = serde_json::to_value(parse_nav_id("nav:needs:codex:p1").unwrap()).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"app": "codex", "intent": "needsRoute", "providerId": "p1"})
        );
    }

    #[test]
    fn problems_drop_attach_failures_once_the_app_routes_again() {
        lock(&ATTACH_FAILURES).clear();
        lock(&SWITCH_FAILURES).clear();
        lock(&ATTACH_FAILURES).push((AppType::Claude, false));
        record_switch_failure(&AppType::Codex, "boom".to_string());
        let visible = [(AppType::Claude, true), (AppType::Codex, true)];
        assert_eq!(collect_problems(None, &visible).len(), 2);
        // Claude Code re-enters routing: the "退回直连" (fell back to direct) problem row disappears.
        let rerouted = [(AppType::Claude, false), (AppType::Codex, true)];
        assert_eq!(
            collect_problems(Some(15721), &rerouted),
            [
                TrayProblem::ServiceDown { port: 15721 },
                TrayProblem::SwitchFailed {
                    app: AppType::Codex,
                    reason: "boom".to_string()
                }
            ]
        );
        assert!(clear_app_problems(&AppType::Codex));
        assert!(!clear_app_problems(&AppType::Codex));
        assert!(collect_problems(None, &rerouted).is_empty());
    }
}
