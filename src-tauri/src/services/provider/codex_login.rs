//! What to do with Codex's `auth.json` when switching.
//!
//! `auth.json` is kept only for the official login: third-party Keys are written in the route
//! table of `config.toml`. When switching there are four outcomes (leave it, write it whole,
//! delete it, replace with a managed account's login), computed by [`plan`] from the target
//! provider, the current login in live and the keep-login switch; it is a pure function.
//!
//! **Login stash.** When the keep-login switch is off, switching to a third party must delete
//!  `auth.json` (during the compatibility period, keep the v3.20.1 behavior) and give it back when
//!  switching back to the official card. This used to be done by backfilling live into the
//!  official card's row on switching away; now there is no backfill: backfill would make the token
//!  travel with cloud sync, and the snapshot in the row does not follow Codex CLI rotation and
//!  becomes invalid after a few days. Instead, the native login that MultiClaude deletes or
//!  overwrites is stored on this device (`~/.cc-switch/codex-login-stash.json`, 0600, not synced)
//!  and given back as is when switching back to the official card. The managed account's login is
//!  in the account manager and does not go into the stash.
//!
//! The OAuth login stored in the official card's row (backfilled by old versions) is read only
//! once, when the stash file is first created, as the initial content of the stash; after that the
//! stash takes precedence and the snapshot in the row is no longer used.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::codex_config::{
    codex_auth_has_credential_login_material, codex_auth_has_login_material,
    codex_auth_has_openai_account_material, codex_live_auth_is_stale_third_party_residue,
    extract_codex_auth_api_key, extract_codex_auth_user_identity,
};

pub(crate) const STASH_FILENAME: &str = "codex-login-stash.json";

/// Format version of the stash file. 1: identifies by user plus workspace (4.0.7); files without
/// this field were written earlier.
const STASH_VERSION: u32 = 1;

/// Native logins stashed on this device, stored by identity.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct LoginStash {
    #[serde(default)]
    pub logins: BTreeMap<String, Value>,
    /// Who was stashed most recently: given back when switching back to an official card with no
    /// login of its own (row `auth` empty).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<String>,
    #[serde(default)]
    pub version: u32,
    /// The stash file already exists. When `false` the content was just initialized from the
    /// snapshot in the official row and must be written once.
    #[serde(skip)]
    pub initialized: bool,
}

impl LoginStash {
    /// The stash file does not exist yet: initialize it with the OAuth login stored in the
    /// official card's row (backfilled by old versions).
    pub fn seeded_from_rows<'a>(row_auths: impl IntoIterator<Item = &'a Value>) -> Self {
        let mut stash = Self {
            version: STASH_VERSION,
            ..Self::default()
        };
        for auth in row_auths {
            if let Some(id) = oauth_identity(auth) {
                stash.logins.entry(id).or_insert_with(|| auth.clone());
            }
        }
        stash
    }

    /// The stash file that was read: older versions are upgraded first (see [`Self::upgraded`]),
    /// and an upgraded one must be written once.
    pub fn loaded<'a>(
        self,
        row_auths: impl IntoIterator<Item = &'a Value>,
        live: Option<&Value>,
    ) -> Self {
        if self.version >= STASH_VERSION {
            return Self {
                initialized: true,
                ..self
            };
        }
        self.upgraded(row_auths, live)
    }

    /// Before 4.0.7 identification was by user only: the key had no workspace, so only one of
    /// several workspaces of the same person was kept, the others surviving only as snapshots in
    /// official card rows. Recompute the keys with the current [`identity`], then restore these
    /// workspaces from the rows: only those whose person is still in the stash or in live (another
    /// of his workspaces is still in use). If neither has him, it means he logged out in Codex, so
    /// do not restore: logout does not come back to life.
    fn upgraded<'a>(
        self,
        row_auths: impl IntoIterator<Item = &'a Value>,
        live: Option<&Value>,
    ) -> Self {
        let last = self
            .last
            .as_ref()
            .and_then(|id| self.logins.get(id))
            .map(identity);
        let mut logins: BTreeMap<String, Value> = self
            .logins
            .into_values()
            .map(|auth| (identity(&auth), auth))
            .collect();
        let live = live.filter(|auth| codex_auth_has_credential_login_material(auth));
        let users: BTreeSet<String> = logins
            .values()
            .chain(live)
            .filter_map(extract_codex_auth_user_identity)
            .collect();
        let live_id = live.map(identity);
        for auth in row_auths {
            let Some(id) = oauth_identity(auth) else {
                continue;
            };
            let same_user =
                extract_codex_auth_user_identity(auth).is_some_and(|user| users.contains(&user));
            if same_user && live_id.as_ref() != Some(&id) {
                logins.entry(id).or_insert_with(|| auth.clone());
            }
        }
        Self {
            logins,
            last,
            version: STASH_VERSION,
            initialized: false,
        }
    }

    fn put(&mut self, auth: &Value) {
        let id = identity(auth);
        self.logins.insert(id.clone(), auth.clone());
        self.last = Some(id);
    }

    fn take(&mut self, id: &str) -> Option<Value> {
        let auth = self.logins.remove(id)?;
        if self.last.as_deref() == Some(id) {
            self.last = None;
        }
        Some(auth)
    }
}

/// Identity of a login: the user in id_token plus the ChatGPT workspace, using the other if one is
/// missing; API Key logins share one slot. The Plus and Team of the same person are two logins
/// (codex-rs `same_owner` also identifies by user plus workspace).
fn identity(auth: &Value) -> String {
    let user = extract_codex_auth_user_identity(auth);
    let account = auth
        .pointer("/tokens/account_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty());
    match (user, account) {
        (Some(user), Some(account)) => format!("{user}|account:{account}"),
        (Some(user), None) => user,
        (None, Some(account)) => format!("account:{account}"),
        (None, None) if extract_codex_auth_api_key(auth).is_some() => "api-key".to_string(),
        (None, None) => "unknown".to_string(),
    }
}

/// The identity when the row stores an OAuth login (not an API Key).
fn oauth_identity(auth: &Value) -> Option<String> {
    codex_auth_has_credential_login_material(auth).then(|| identity(auth))
}

/// Who the official card wants in `auth.json`: the identity of the OAuth login in the row, or the
/// digest of the API Key; empty when the row stores no login (follows Codex's current login). It
/// is part of the proxy contract: two official cards wanting different accounts have different
/// contracts, so changing route in proxy mode switches the login just as direct mode does.
pub(crate) fn official_login_requirement(row_auth: &Value) -> Option<String> {
    if is_api_key_credential(row_auth) {
        return extract_codex_auth_api_key(row_auth)
            .and_then(|key| crate::live::engine::digest(Some(key.as_bytes())))
            .map(|key| format!("api-key:{key}"));
    }
    oauth_identity(row_auth)
}

/// The official card's row stores an API Key (direct OpenAI API): a static credential that does
/// not expire, written as is.
fn is_api_key_credential(auth: &Value) -> bool {
    extract_codex_auth_api_key(auth).is_some() && !codex_auth_has_credential_login_material(auth)
}

/// The Key old versions wrote into `auth.json` when switching to a third party (only
/// `OPENAI_API_KEY`, and it is exactly some third-party provider's Key). It counts as a leftover
/// only if it can be proven MultiClaude wrote it; a Key the user logged in with through `codex
/// login --api-key` does not count.
fn is_residue(auth: &Value, third_party_keys: &[String]) -> bool {
    codex_live_auth_is_stale_third_party_residue(auth)
        && extract_codex_auth_api_key(auth).is_some_and(|key| third_party_keys.contains(&key))
}

/// What the target provider requires of `auth.json`.
#[derive(Debug, Clone, Copy)]
pub(crate) enum AuthTarget<'a> {
    /// Direct third party: delete `auth.json` when the keep-login switch is off.
    ThirdParty { preserve: bool },
    /// Proxy third-party route: do not touch the user's native login (request credentials are
    /// injected by the proxy).
    ProxyThirdParty,
    /// Official card with no bound managed account (direct, or the proxy's official route).
    Official { row_auth: &'a Value },
    /// Managed account: write its login whole.
    Managed { auth: &'a Value },
}

pub(crate) struct AuthInput<'a> {
    /// Live's `auth.json` (`None` if the file does not exist; unparseable is treated as
    /// non-object).
    pub live: Option<&'a Value>,
    /// Live holds some managed account's login (must be cleared on switching away, not stashed).
    pub live_is_managed: bool,
    /// Keys in third-party provider rows, used to recognize leftovers from old versions.
    pub third_party_keys: &'a [String],
    /// The card switched away from is an official card with no bound managed account (its row
    /// `auth`): no login in live means the user logged out in Codex, so the corresponding login in
    /// the stash is invalidated too, so that switching back does not log in again.
    pub leaving_official: Option<&'a Value>,
    pub target: AuthTarget<'a>,
    pub stash: LoginStash,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct AuthPlan {
    /// `None` leave it; `Some(None)` delete; `Some(Some(v))` write `v` whole.
    pub auth: Option<Option<Value>>,
    /// New content when the stash changed.
    pub stash: Option<LoginStash>,
    /// Whether `auth.json` has a login after writing (the third-party route table's
    /// `requires_openai_auth` follows it; computed separately when the login is in the system
    /// keychain, see `codex_direct`).
    pub login_on_disk: bool,
}

pub(crate) fn plan(input: AuthInput<'_>) -> AuthPlan {
    let original = input.stash.clone();
    let mut stash = input.stash;
    let managed = input.live_is_managed;
    let residue = input
        .live
        .is_some_and(|auth| !managed && is_residue(auth, input.third_party_keys));
    let native = input
        .live
        .filter(|auth| !managed && !residue && codex_auth_has_login_material(auth));

    if let Some(row_auth) = input.leaving_official {
        if native.is_none() && !managed {
            match oauth_identity(row_auth) {
                Some(id) => {
                    stash.take(&id);
                }
                None => {
                    if let Some(last) = stash.last.take() {
                        stash.logins.remove(&last);
                    }
                }
            }
            stash.last = None;
        }
    }

    let auth = match input.target {
        AuthTarget::ThirdParty { preserve } => {
            if let Some(live) = native.filter(|_| !preserve) {
                stash.put(live);
            }
            // With keep-login off, leave no auth.json at all beside a third-party route (writing
            // `{}` does not equal logging out).
            (managed || residue || (!preserve && input.live.is_some())).then_some(None)
        }
        AuthTarget::ProxyThirdParty => managed.then_some(None),
        AuthTarget::Managed { auth } => {
            if let Some(live) = native {
                stash.put(live);
            }
            Some(Some(auth.clone()))
        }
        AuthTarget::Official { row_auth } => {
            official(row_auth, native, managed || residue, &mut stash)
        }
    };

    // Counts only things Codex would use to log in (OAuth token, API Key, etc.); Bedrock
    // credentials and metadata do not count.
    let login_on_disk = match &auth {
        None => native.is_some_and(codex_auth_has_openai_account_material),
        Some(None) => false,
        Some(Some(auth)) => codex_auth_has_openai_account_material(auth),
    };
    let changed = stash != original || !original.initialized;
    AuthPlan {
        auth,
        stash: changed.then_some(LoginStash {
            initialized: true,
            ..stash
        }),
        login_on_disk,
    }
}

/// Switching to an official card with no bound managed account. `clearable` means what live holds
/// is something to clear (a managed account's login, or a leftover third-party Key from old
/// versions).
fn official(
    row_auth: &Value,
    native: Option<&Value>,
    clearable: bool,
    stash: &mut LoginStash,
) -> Option<Option<Value>> {
    if is_api_key_credential(row_auth) {
        if let Some(live) = native.filter(|live| *live != row_auth) {
            stash.put(live);
        }
        return Some(Some(row_auth.clone()));
    }

    let wanted = oauth_identity(row_auth);
    if let Some(live) = native {
        // No login stored in the row: follow Codex's current login. The stored one is the current
        // person: leave it.
        let id = wanted.filter(|id| identity(live) != *id)?;
        // The row stores another person: replace only if the stash has him, otherwise leave it
        // (the snapshot in the row may be long invalid, or he may have logged out in Codex).
        // Workspaces missed by old versions are restored when reading the stash (see
        // `LoginStash::upgraded`).
        let saved = stash.take(&id)?;
        stash.put(live);
        return Some(Some(saved));
    }

    let restored = match wanted {
        Some(id) => stash.take(&id),
        None => stash.last.clone().and_then(|id| stash.take(&id)),
    };
    match restored {
        Some(saved) => Some(Some(saved)),
        None => clearable.then_some(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// One login per person per workspace (id_token is a real JWT, from which the user can be
    /// decoded just as in what Codex writes).
    fn login(account: &str) -> Value {
        workspace_login(&format!("user-{account}"), account)
    }

    fn workspace_login(user: &str, account: &str) -> Value {
        json!({
            "auth_mode": "chatgpt",
            "OPENAI_API_KEY": null,
            "tokens": {
                "id_token": crate::codex_config::test_codex_id_token(user),
                "access_token": format!("access-{account}"),
                "refresh_token": format!("refresh-{account}"),
                "account_id": account,
            },
        })
    }

    fn key(account: &str) -> String {
        format!("sub:user-{account}|account:{account}")
    }

    fn input<'a>(
        live: Option<&'a Value>,
        target: AuthTarget<'a>,
        stash: LoginStash,
    ) -> AuthInput<'a> {
        AuthInput {
            live,
            live_is_managed: false,
            third_party_keys: &[],
            leaving_official: None,
            target,
            stash,
        }
    }

    fn ready() -> LoginStash {
        LoginStash {
            version: STASH_VERSION,
            initialized: true,
            ..LoginStash::default()
        }
    }

    #[test]
    fn preservation_off_stashes_the_login_and_gives_it_back_on_the_way_to_official() {
        let alice = login("alice");
        let empty = json!({});

        let away = plan(input(
            Some(&alice),
            AuthTarget::ThirdParty { preserve: false },
            ready(),
        ));
        assert_eq!(away.auth, Some(None), "auth.json is deleted");
        assert!(!away.login_on_disk);
        let stash = away.stash.expect("login stashed");

        let back = plan(input(
            None,
            AuthTarget::Official { row_auth: &empty },
            stash,
        ));
        assert_eq!(back.auth, Some(Some(alice)), "the same login comes back");
        assert!(back.stash.expect("stash emptied").logins.is_empty());
    }

    #[test]
    fn preservation_on_leaves_the_login_alone() {
        let alice = login("alice");
        let away = plan(input(
            Some(&alice),
            AuthTarget::ThirdParty { preserve: true },
            ready(),
        ));
        assert_eq!(away.auth, None);
        assert!(away.login_on_disk);
        assert_eq!(away.stash, None);
    }

    #[test]
    fn logging_out_on_the_official_card_sticks() {
        let alice = login("alice");
        let empty = json!({});
        let mut stash = ready();
        stash.put(&alice);

        // Switching away after logging out on the official card: the login in the stash is
        // invalidated.
        let away = plan(AuthInput {
            leaving_official: Some(&empty),
            ..input(None, AuthTarget::ThirdParty { preserve: false }, stash)
        });
        let stash = away.stash.expect("stash updated");
        assert!(stash.logins.is_empty());

        let back = plan(input(
            None,
            AuthTarget::Official { row_auth: &empty },
            stash,
        ));
        assert_eq!(back.auth, None, "stays logged out");
    }

    #[test]
    fn stale_row_snapshots_are_only_a_one_time_seed() {
        let alice = login("alice");
        let stash = LoginStash::seeded_from_rows([&alice]);
        assert!(!stash.initialized);

        // Before the upgrade, when switching to a third party, the old version deleted auth.json
        // and backfilled the login into the official row: give it back on the first switch back
        // to official.
        let back = plan(input(
            None,
            AuthTarget::Official { row_auth: &alice },
            stash,
        ));
        assert_eq!(back.auth, Some(Some(alice.clone())));
        let stash = back.stash.expect("stash file created");
        assert!(stash.initialized && stash.logins.is_empty());

        // Then logging out in Codex and switching back to this card: the old snapshot in the row
        // is no longer used.
        let again = plan(input(
            None,
            AuthTarget::Official { row_auth: &alice },
            stash,
        ));
        assert_eq!(again.auth, None);
    }

    #[test]
    fn switching_between_official_cards_of_different_accounts_swaps_logins() {
        let alice = login("alice");
        let bob = login("bob");
        let stash = LoginStash::seeded_from_rows([&alice, &bob]);

        let to_bob = plan(input(
            Some(&alice),
            AuthTarget::Official { row_auth: &bob },
            stash,
        ));
        assert_eq!(to_bob.auth, Some(Some(bob.clone())));
        let stash = to_bob.stash.unwrap();
        assert!(stash.logins.contains_key(&key("alice")), "alice stashed");

        // bob's login in live was rotated by the CLI: what is stored when switching back to alice
        // is the rotated one.
        let mut rotated_bob = bob.clone();
        rotated_bob["tokens"]["refresh_token"] = json!("refresh-bob-2");
        let to_alice = plan(input(
            Some(&rotated_bob),
            AuthTarget::Official { row_auth: &alice },
            stash,
        ));
        assert_eq!(to_alice.auth, Some(Some(alice)));
        assert_eq!(
            to_alice.stash.unwrap().logins[&key("bob")],
            rotated_bob,
            "the rotated login is what gets stashed"
        );
    }

    /// #8054: Plus and Team logins with the same email have the same user and different
    /// workspaces, and are two logins.
    #[test]
    fn workspaces_of_the_same_person_are_separate_logins() {
        let plus = workspace_login("same-person", "ws-plus");
        let team = workspace_login("same-person", "ws-team");
        let stash = LoginStash::seeded_from_rows([&plus, &team]);
        assert_eq!(stash.logins.len(), 2, "both workspaces are seeded");

        let to_team = plan(input(
            Some(&plus),
            AuthTarget::Official { row_auth: &team },
            stash,
        ));
        assert_eq!(to_team.auth, Some(Some(team.clone())));
        let stash = to_team.stash.unwrap();
        assert_eq!(
            stash.logins["sub:same-person|account:ws-plus"], plus,
            "the Plus login is stashed, not taken for the Team one"
        );

        let back = plan(input(
            Some(&team),
            AuthTarget::Official { row_auth: &plus },
            stash,
        ));
        assert_eq!(back.auth, Some(Some(plus)));
    }

    /// Log out on the official card, switch to someone else and back: the old snapshot in the row
    /// is not used, and logout does not come back to life.
    #[test]
    fn a_logged_out_login_is_not_revived_from_the_row() {
        let alice = login("alice");
        let bob = login("bob");
        let mut stash = ready();
        stash.put(&bob);

        let to_bob = plan(AuthInput {
            leaving_official: Some(&alice),
            ..input(None, AuthTarget::Official { row_auth: &bob }, stash)
        });
        assert_eq!(to_bob.auth, Some(Some(bob.clone())));

        let back = plan(input(
            Some(&bob),
            AuthTarget::Official { row_auth: &alice },
            to_bob.stash.unwrap(),
        ));
        assert_eq!(back.auth, None, "alice stays logged out");
    }

    /// Stash written before 4.0.7: the key has only the user, so only one of several workspaces of
    /// the same person remains.
    fn stash_file(logins: Value) -> LoginStash {
        serde_json::from_value(json!({ "logins": logins })).unwrap()
    }

    #[test]
    fn older_stash_files_get_the_merged_workspaces_back_from_the_rows() {
        let plus = workspace_login("same-person", "ws-plus");
        let team1 = workspace_login("same-person", "ws-team1");
        let team2 = workspace_login("same-person", "ws-team2");
        let mut team1_row = team1.clone();
        team1_row["tokens"]["refresh_token"] = json!("refresh-old");

        let stash = stash_file(json!({ "sub:same-person": team1 }))
            .loaded([&plus, &team1_row, &team2], Some(&plus));
        assert_eq!(stash.version, STASH_VERSION);
        assert!(!stash.initialized, "the upgraded stash is written once");
        assert_eq!(
            stash.logins.keys().collect::<Vec<_>>(),
            [
                "sub:same-person|account:ws-team1",
                "sub:same-person|account:ws-team2"
            ],
            "the live workspace is not stashed"
        );
        assert_eq!(
            stash.logins["sub:same-person|account:ws-team1"], team1,
            "the stash beats the row snapshot"
        );

        let to_team2 = plan(input(
            Some(&plus),
            AuthTarget::Official { row_auth: &team2 },
            stash,
        ));
        assert_eq!(to_team2.auth, Some(Some(team2)));
    }

    #[test]
    fn upgrading_an_older_stash_does_not_revive_logged_out_people() {
        let alice = login("alice");
        let bob = login("bob");
        // alice logged out in Codex and then switched to bob: she is not in the stash, live is
        // bob.
        let stash = stash_file(json!({})).loaded([&alice, &bob], Some(&bob));
        assert!(stash.logins.is_empty());
    }

    #[test]
    fn upgraded_stash_files_are_left_as_they_are() {
        let plus = workspace_login("same-person", "ws-plus");
        let team = workspace_login("same-person", "ws-team");
        let stash = ready().loaded([&plus, &team], Some(&plus));
        assert!(stash.initialized);
        assert!(
            stash.logins.is_empty(),
            "a later logout of the Team login sticks"
        );
    }

    #[test]
    fn a_card_without_its_own_login_follows_the_live_one() {
        let alice = login("alice");
        let empty = json!({});
        let plan = plan(input(
            Some(&alice),
            AuthTarget::Official { row_auth: &empty },
            ready(),
        ));
        assert_eq!(plan.auth, None);
    }

    #[test]
    fn an_api_key_official_card_always_writes_its_key_and_stashes_the_login() {
        let alice = login("alice");
        let api = json!({ "OPENAI_API_KEY": "sk-openai" });
        let plan = plan(input(
            Some(&alice),
            AuthTarget::Official { row_auth: &api },
            ready(),
        ));
        assert_eq!(plan.auth, Some(Some(api)));
        assert!(plan.stash.unwrap().logins.contains_key(&key("alice")));
    }

    #[test]
    fn only_provable_residue_is_deleted() {
        let empty = json!({});
        let keys = vec!["sk-relay".to_string()];
        let residue = json!({ "OPENAI_API_KEY": "sk-relay" });
        let own = json!({ "OPENAI_API_KEY": "sk-my-own-openai-key" });

        let cleared = plan(AuthInput {
            third_party_keys: &keys,
            ..input(
                Some(&residue),
                AuthTarget::Official { row_auth: &empty },
                ready(),
            )
        });
        assert_eq!(cleared.auth, Some(None), "old third-party key is removed");

        let kept = plan(AuthInput {
            third_party_keys: &keys,
            ..input(
                Some(&own),
                AuthTarget::Official { row_auth: &empty },
                ready(),
            )
        });
        assert_eq!(kept.auth, None, "the user's own API key login stays");
    }

    #[test]
    fn managed_logins_are_cleared_and_never_stashed() {
        let managed = login("managed");
        let empty = json!({});
        for target in [
            AuthTarget::ThirdParty { preserve: true },
            AuthTarget::ProxyThirdParty,
            AuthTarget::Official { row_auth: &empty },
        ] {
            let plan = plan(AuthInput {
                live_is_managed: true,
                ..input(Some(&managed), target, ready())
            });
            assert_eq!(plan.auth, Some(None), "{target:?}");
            assert_eq!(plan.stash, None, "{target:?}");
        }
    }

    #[test]
    fn the_proxy_never_touches_the_native_login() {
        let alice = login("alice");
        let plan = plan(input(Some(&alice), AuthTarget::ProxyThirdParty, ready()));
        assert_eq!(plan.auth, None);
        assert!(plan.login_on_disk);
    }
}
