//! The fixture team behind `gaebu dev seed`.

use super::*;

/// Seed spec for `gaebu dev seed` (non-default home only).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SeedSpec {
    pub team: String,
    pub project: String,
    pub commander_alias: String,
    pub commander_session: Option<String>,
    pub commander_tool: Option<Tool>,
    /// Members as (alias, session id, tool); bound immediately when a session id is given.
    pub members: Vec<(String, Option<String>, Option<Tool>)>,
}

/// Build a fixture team with `Attest::Fixture` evidence. The caller (CLI)
/// must have refused on the default home already.
pub fn dev_seed(st: &mut State, now: Ms, spec: &SeedSpec) -> Result<Outcome> {
    let ev = Evidence {
        session_id: "fixture".into(),
        prompt_seq: now,
        sha256: format!("fixture-{}-{now}", spec.team),
        attest: Attest::Fixture,
        quote: "development fixture".into(),
        at: now,
        strength: crate::model::Strength::Explicit,
    };
    let appointed = root_appoint(
        st,
        now,
        &ev,
        &spec.commander_alias,
        Some(&spec.team),
        &spec.project,
        None,
    )?;
    if let Some(session) = &spec.commander_session {
        confirm_binding(
            st,
            now,
            session,
            spec.commander_tool.unwrap_or(Tool::Codex),
            &spec.commander_alias,
        )?;
    }
    let aliases: Vec<_> = spec.members.iter().map(|(a, _, _)| a.clone()).collect();
    root_assign(st, now, &ev, &aliases, &spec.commander_alias)?;
    for (alias, session, tool) in &spec.members {
        if let Some(session) = session {
            confirm_binding(st, now, session, tool.unwrap_or(Tool::Codex), alias)?;
        }
    }
    Ok(appointed)
}
