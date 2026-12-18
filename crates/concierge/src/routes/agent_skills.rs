//! Reusable Playbook Skills (`agent_skills`).
//!
//! A Skill is reusable guidance for a model brain or a dispatched worker
//! round. Creating, editing, enabling, disabling, importing or exporting one
//! NEVER creates, widens or waives a Grant, ProjectBinding, approval or Ticket.
//! The `SKILL.md` format is the widely used Markdown + YAML frontmatter
//! document (`name`, `description`, optional `slug`).
use crate::api::*;
use axum::extract::State as AppState;
use axum::http::StatusCode;
use axum::Json;
use rusqlite::params;
use serde_json::{json, Value};

const SKILL_SCOPES: [&str; 2] = ["user", "project"];
const MAX_SKILL_NAME_CHARS: usize = 120;
const MAX_SKILL_DESCRIPTION_CHARS: usize = 500;
const MAX_SKILL_INSTRUCTIONS_BYTES: usize = 32_000;
const MAX_SKILL_MD_BYTES: usize = 64_000;

/// Normalized lowercase ASCII slug: `[a-z0-9][a-z0-9_-]{0,63}`.
pub fn normalize_slug(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_start_matches('/').to_ascii_lowercase();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return None;
    }
    let mut characters = trimmed.chars();
    let first = characters.next()?;
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return None;
    }
    if !characters.all(|character| {
        character.is_ascii_lowercase()
            || character.is_ascii_digit()
            || character == '-'
            || character == '_'
    }) {
        return None;
    }
    Some(trimmed)
}

/// Derive a slug from a human name: ASCII slugify, falling back to a short
/// random `skill-<hex>` identifier when the name has no usable ASCII letters.
pub fn derive_slug(name: &str) -> String {
    let mut slug = String::new();
    let mut separator = false;
    for character in name.chars() {
        if slug.len() >= 48 {
            break;
        }
        if character.is_ascii_alphanumeric() {
            if separator && !slug.is_empty() {
                slug.push('-');
            }
            slug.push(character.to_ascii_lowercase());
            separator = false;
        } else {
            separator = true;
        }
    }
    let slug = slug.trim_matches('-').to_owned();
    if !slug.is_empty() && slug.len() <= 64 {
        return slug;
    }
    let unique = uuid::Uuid::new_v4().simple().to_string();
    format!("skill-{}", &unique[..8])
}

fn trim_control_free(value: &str, max_chars: usize, field: &str) -> ApiResult<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(ApiError::bad(format!("{field} must be nonempty")));
    }
    if trimmed.chars().count() > max_chars {
        return Err(ApiError::bad(format!(
            "{field} must be at most {max_chars} characters"
        )));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(ApiError::bad(format!(
            "{field} must not contain control characters"
        )));
    }
    Ok(trimmed.to_owned())
}

fn validate_skill_name(value: &str) -> ApiResult<String> {
    trim_control_free(value, MAX_SKILL_NAME_CHARS, "name")
}

fn validate_skill_description(value: &str) -> ApiResult<String> {
    trim_control_free(value, MAX_SKILL_DESCRIPTION_CHARS, "description")
}

fn validate_skill_instructions(value: &str) -> ApiResult<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(ApiError::bad("instructions must be nonempty"));
    }
    if trimmed.len() > MAX_SKILL_INSTRUCTIONS_BYTES {
        return Err(ApiError::bad(format!(
            "instructions must be at most {MAX_SKILL_INSTRUCTIONS_BYTES} bytes"
        )));
    }
    if trimmed
        .chars()
        .any(|character| character.is_control() && !matches!(character, '\n' | '\r' | '\t'))
    {
        return Err(ApiError::bad(
            "instructions must not contain control characters",
        ));
    }
    if store::contains_credential_value(trimmed) {
        return Err(ApiError::bad(
            "instructions must not contain credential values; reference an environment variable or credential store instead",
        ));
    }
    Ok(trimmed.to_owned())
}

fn validate_scope(value: &str) -> ApiResult<String> {
    if !SKILL_SCOPES.contains(&value) {
        return Err(ApiError::bad("scope must be user or project"));
    }
    Ok(value.to_owned())
}

/// Parsed `SKILL.md` document. All values are optional so callers can fall
/// back to structured fields or report a precise validation error.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedSkillMd {
    pub name: Option<String>,
    pub description: Option<String>,
    pub slug: Option<String>,
    pub instructions: String,
}

fn unquote_yaml_scalar(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2 {
        let bytes = trimmed.as_bytes();
        if (bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[bytes.len() - 1] == b'\'')
        {
            return trimmed[1..trimmed.len() - 1].to_owned();
        }
    }
    trimmed.to_owned()
}

fn is_yaml_block_indicator(value: &str) -> bool {
    let trimmed = value.trim();
    let indicator = trimmed.trim_start_matches(['>', '|']);
    let indicator_len = trimmed.len() - indicator.len();
    indicator_len > 0
        && indicator
            .chars()
            .all(|character| matches!(character, '+' | '-'))
}

fn score_heading(line: &str) -> Option<String> {
    let trimmed = line.trim();
    let hashes = trimmed
        .chars()
        .take_while(|character| *character == '#')
        .count();
    if hashes == 0 || hashes > 6 {
        return None;
    }
    let rest = trimmed[hashes..].strip_prefix(' ')?;
    let heading = rest.trim().trim_end_matches('#').trim();
    (!heading.is_empty()).then(|| heading.to_owned())
}

/// Parse a Markdown `SKILL.md` document with optional YAML frontmatter
/// delimited by `---` lines. Supports single-line scalars, quoted scalars and
/// folded (`>`) / literal (`|`) multi-line blocks. Without frontmatter the
/// first Markdown heading becomes the fallback name.
pub fn parse_skill_md(raw: &str) -> ParsedSkillMd {
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let mut lines = normalized.lines();
    let first = lines.next().unwrap_or_default();
    if first.trim() != "---" {
        let heading = normalized.lines().find_map(score_heading);
        return ParsedSkillMd {
            name: heading,
            description: None,
            slug: None,
            instructions: normalized.trim().to_owned(),
        };
    }
    let body_lines: Vec<&str> = lines.collect();
    let Some(frontmatter_end) = body_lines.iter().position(|line| line.trim() == "---") else {
        return ParsedSkillMd {
            instructions: normalized.trim().to_owned(),
            ..ParsedSkillMd::default()
        };
    };
    let frontmatter = &body_lines[..frontmatter_end];
    let body = body_lines[frontmatter_end + 1..].join("\n");
    let mut parsed = ParsedSkillMd {
        instructions: body.trim().to_owned(),
        ..ParsedSkillMd::default()
    };
    let mut index = 0usize;
    while index < frontmatter.len() {
        let line = frontmatter[index];
        index += 1;
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if line.starts_with(' ') || line.starts_with('\t') {
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        if !matches!(key.as_str(), "name" | "description" | "slug") {
            continue;
        }
        let indicator = value.trim();
        let value = if is_yaml_block_indicator(indicator) {
            let folded = indicator.starts_with('>');
            let mut block_lines: Vec<String> = Vec::new();
            let mut block_indent: Option<usize> = None;
            while index < frontmatter.len() {
                let candidate = frontmatter[index];
                if candidate.trim().is_empty() {
                    block_lines.push(String::new());
                    index += 1;
                    continue;
                }
                let indent = candidate.len() - candidate.trim_start().len();
                let required = block_indent.unwrap_or(1);
                if indent < required {
                    break;
                }
                if block_indent.is_none() {
                    block_indent = Some(indent);
                }
                let slice = &candidate[indent..];
                block_lines.push(slice.trim_end().to_owned());
                index += 1;
            }
            while block_lines.last().is_some_and(|line| line.is_empty()) {
                block_lines.pop();
            }
            if folded {
                block_lines.join(" ")
            } else {
                block_lines.join("\n")
            }
        } else {
            unquote_yaml_scalar(value)
        };
        let value = value.trim().to_owned();
        if value.is_empty() {
            continue;
        }
        match key.as_str() {
            "name" => parsed.name = Some(value),
            "description" => parsed.description = Some(value),
            "slug" => parsed.slug = Some(value),
            _ => {}
        }
    }
    parsed
}

fn yaml_single_line(value: &str) -> String {
    let cleaned: String = value
        .chars()
        .map(|character| {
            if character == '\n' || character == '\r' {
                ' '
            } else {
                character
            }
        })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return "\"\"".to_owned();
    }
    let sensitive = trimmed
        .starts_with(|character: char| "-?:,[]{}#&*!|>'\"%@`".contains(character))
        || trimmed.contains(": ")
        || trimmed.ends_with(':')
        || trimmed.contains(" #")
        || trimmed.starts_with(' ');
    if sensitive {
        format!("\"{}\"", trimmed.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        trimmed.to_owned()
    }
}

/// Export a Skill as a standard `SKILL.md` document.
pub fn export_skill_md(skill: &Value) -> String {
    let name = yaml_single_line(skill["name"].as_str().unwrap_or_default());
    let slug = yaml_single_line(skill["slug"].as_str().unwrap_or_default());
    let description = yaml_single_line(skill["description"].as_str().unwrap_or_default());
    let instructions = skill["instructions"].as_str().unwrap_or_default().trim();
    format!("---\nname: {name}\nslug: {slug}\ndescription: {description}\n---\n\n{instructions}\n")
}

fn skill_row(store: &store::Store, id: &str) -> ApiResult<Value> {
    let row = store
        .query("SELECT * FROM agent_skills WHERE id=?1", [id])?
        .into_iter()
        .next()
        .ok_or_else(|| ApiError::missing("Agent Skill not found"))?;
    let row = store::agent_skill_public_projection(row);
    let mut view = row.clone();
    view["skill_md"] = json!(export_skill_md(&row));
    Ok(view)
}

#[derive(Deserialize)]
pub(crate) struct AgentSkillQuery {
    scope: Option<String>,
    project_id: Option<String>,
    enabled: Option<String>,
}

fn parse_enabled_query(value: Option<&str>) -> ApiResult<Option<bool>> {
    match value {
        None => Ok(None),
        Some("true") | Some("1") => Ok(Some(true)),
        Some("false") | Some("0") => Ok(Some(false)),
        Some(_) => Err(ApiError::bad("enabled must be true or false")),
    }
}

pub(crate) async fn list_agent_skills(
    AppState(state): AppState<Arc<State>>,
    query: axum::extract::Query<AgentSkillQuery>,
) -> ApiResult<Json<Value>> {
    let scope = match query.scope.as_deref() {
        None => None,
        Some(scope) => Some(validate_scope(scope)?),
    };
    if let Some(project) = &query.project_id {
        if project.trim().is_empty() || project.len() > 160 {
            return Err(ApiError::bad(
                "project_id must be a bounded registered Project ID",
            ));
        }
    }
    let enabled = parse_enabled_query(query.enabled.as_deref())?;
    let store = state.lock()?;
    let rows = store.query(
        "SELECT * FROM agent_skills
         WHERE (?1 IS NULL OR scope=?1)
           AND (?2 IS NULL OR project_id=?2)
           AND (?3 IS NULL OR enabled=?3)
         ORDER BY CASE WHEN scope='project' THEN 0 ELSE 1 END, updated_at DESC, id
         LIMIT 500",
        params![scope, query.project_id, enabled.map(|value| value as i64)],
    )?;
    let skills = rows
        .into_iter()
        .map(store::agent_skill_public_projection)
        .collect::<Vec<_>>();
    Ok(Json(json!({
        "skills": skills,
        "policy": "Skill 只是流程说明：加载或使用 Skill 不会创建、扩大或绕过 Grant、ProjectBinding 与审批。",
    })))
}

fn validate_project(
    store: &store::Store,
    scope: &str,
    project_id: Option<&str>,
) -> ApiResult<Option<String>> {
    if scope == "user" {
        if project_id.is_some() {
            return Err(ApiError::bad(
                "A user-scoped Skill must not carry a project_id",
            ));
        }
        return Ok(None);
    }
    let Some(project) = project_id else {
        return Err(ApiError::bad(
            "A project-scoped Skill requires an explicit registered project_id",
        ));
    };
    if project.trim().is_empty() || project.len() > 160 {
        return Err(ApiError::bad(
            "project_id must be a bounded registered Project ID",
        ));
    }
    if store.get("projects", project)?.is_none() {
        return Err(ApiError::missing("Skill scope project not found"));
    }
    Ok(Some(project.to_owned()))
}

pub(crate) async fn create_agent_skill(
    AppState(state): AppState<Arc<State>>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    if !body.is_object() {
        return Err(ApiError::bad("Agent Skill body must be a JSON object"));
    }
    let parsed = match body.get("skill_md") {
        Some(Value::String(raw)) => {
            if raw.len() > MAX_SKILL_MD_BYTES {
                return Err(ApiError::bad(format!(
                    "skill_md must be at most {MAX_SKILL_MD_BYTES} bytes"
                )));
            }
            Some(parse_skill_md(raw))
        }
        Some(Value::Null) | None => None,
        Some(_) => return Err(ApiError::bad("skill_md must be a string")),
    };
    let pick = |field: &str| -> ApiResult<Option<String>> {
        match body.get(field) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(value)) => Ok(Some(value.clone())),
            Some(_) => Err(ApiError::bad(format!("{field} must be a string"))),
        }
    };
    let structured_name = pick("name")?;
    let structured_description = pick("description")?;
    let structured_slug = pick("slug")?;
    let structured_instructions = pick("instructions")?;
    let name_raw = structured_name
        .or_else(|| parsed.as_ref().and_then(|parsed| parsed.name.clone()))
        .ok_or_else(|| ApiError::bad("name is required (or provide skill_md with a name)"))?;
    let description_raw = structured_description
        .or_else(|| {
            parsed
                .as_ref()
                .and_then(|parsed| parsed.description.clone())
        })
        .unwrap_or_default();
    let instructions_raw = structured_instructions
        .or_else(|| parsed.as_ref().map(|parsed| parsed.instructions.clone()))
        .unwrap_or_default();
    let name = validate_skill_name(&name_raw)?;
    let description = validate_skill_description(&description_raw).map_err(|_| {
        ApiError::bad("description is required (1..=500 characters without control characters)")
    })?;
    let instructions = validate_skill_instructions(&instructions_raw)?;
    let scope = match body.get("scope") {
        None | Some(Value::Null) => "user".to_owned(),
        Some(Value::String(scope)) => validate_scope(scope)?,
        Some(_) => return Err(ApiError::bad("scope must be user or project")),
    };
    let project_id = match body.get("project_id") {
        None | Some(Value::Null) => None,
        Some(Value::String(project)) => Some(project.as_str()),
        Some(_) => return Err(ApiError::bad("project_id must be a registered Project ID")),
    };
    let enabled = match body.get("enabled") {
        None | Some(Value::Null) => true,
        Some(Value::Bool(enabled)) => *enabled,
        Some(_) => return Err(ApiError::bad("enabled must be a boolean")),
    };
    let slug = match structured_slug
        .filter(|slug| !slug.trim().is_empty())
        .or_else(|| {
            parsed
                .as_ref()
                .and_then(|parsed| parsed.slug.clone())
                .filter(|slug| !slug.trim().is_empty())
        }) {
        Some(slug) => normalize_slug(&slug)
            .ok_or_else(|| ApiError::bad("slug must match [a-z0-9][a-z0-9_-]{0,63}"))?,
        None => derive_slug(&name),
    };
    let store = state.lock()?;
    let project_id = validate_project(&store, &scope, project_id)?;
    let id = id("skill");
    let at = now();
    store.conn().execute("BEGIN IMMEDIATE", [])?;
    let result = (|| -> ApiResult<Value> {
        // A deterministic slug collision is reported before the unique index
        // error so the public error code is stable across SQLite versions.
        let duplicate = store.query(
            "SELECT id FROM agent_skills WHERE slug=?1 AND ((scope='user' AND ?2 IS NULL) OR (scope='project' AND project_id=?2)) LIMIT 1",
            params![slug, project_id],
        )?;
        if !duplicate.is_empty() {
            return Err(ApiError::conflict(
                "skill_slug_conflict",
                "A Skill with this slug already exists in the same scope; choose a different slug",
            ));
        }
        store.conn().execute(
            "INSERT INTO agent_skills(id,slug,name,description,instructions,scope,project_id,enabled,version,last_used_at,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,1,NULL,?9,?9)",
            params![id, slug, name, description, instructions, scope, project_id, enabled as i64, at],
        )?;
        store
            .audit(
                None,
                "client",
                "agent_skill.created",
                &json!({
                    "skill_id": id,
                    "slug": slug,
                    "scope": scope,
                    "project_id": project_id,
                    "enabled": enabled,
                    "authority_changed": false,
                    "grant_created": false,
                }),
            )
            .map_err(|_| {
                ApiError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "audit_write_failed",
                    "Agent Skill audit could not be written; the Skill creation was rolled back.",
                )
            })?;
        skill_row(&store, &id)
    })();
    let persisted = match result {
        Ok(persisted) => persisted,
        Err(error) => {
            store.conn().execute("ROLLBACK", [])?;
            return Err(error);
        }
    };
    if let Err(error) = store.conn().execute("COMMIT", []) {
        store.conn().execute("ROLLBACK", [])?;
        return Err(error.into());
    }
    Ok(Json(json!({
        "skill": persisted,
        "id": persisted["id"],
        "slug": persisted["slug"],
        "grant_created": false,
        "authority_changed": false,
    })))
}

pub(crate) async fn get_agent_skill(
    AppState(state): AppState<Arc<State>>,
    axum::extract::Path(skill_id): axum::extract::Path<String>,
) -> ApiResult<Json<Value>> {
    let store = state.lock()?;
    let skill = skill_row(&store, &skill_id)?;
    Ok(Json(json!({"skill": skill})))
}

pub(crate) async fn update_agent_skill(
    AppState(state): AppState<Arc<State>>,
    axum::extract::Path(skill_id): axum::extract::Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    if !body.is_object() {
        return Err(ApiError::bad("Agent Skill update must be a JSON object"));
    }
    let parsed = match body.get("skill_md") {
        Some(Value::String(raw)) => {
            if raw.len() > MAX_SKILL_MD_BYTES {
                return Err(ApiError::bad(format!(
                    "skill_md must be at most {MAX_SKILL_MD_BYTES} bytes"
                )));
            }
            Some(parse_skill_md(raw))
        }
        Some(Value::Null) | None => None,
        Some(_) => return Err(ApiError::bad("skill_md must be a string")),
    };
    let field = |name: &str| -> ApiResult<Option<String>> {
        match body.get(name) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(value)) => Ok(Some(value.clone())),
            Some(_) => Err(ApiError::bad(format!("{name} must be a string"))),
        }
    };
    let name_override = match field("name")? {
        Some(value) => Some(validate_skill_name(&value)?),
        None => None,
    };
    let description_override = match field("description")? {
        Some(value) => Some(validate_skill_description(&value)?),
        None => None,
    };
    let instructions_override = match field("instructions")? {
        Some(value) => Some(validate_skill_instructions(&value)?),
        None => None,
    };
    let slug_override = match field("slug")? {
        Some(value) => Some(
            normalize_slug(&value)
                .ok_or_else(|| ApiError::bad("slug must match [a-z0-9][a-z0-9_-]{0,63}"))?,
        ),
        None => None,
    };
    let scope_override = match body.get("scope") {
        None | Some(Value::Null) => None,
        Some(Value::String(scope)) => Some(validate_scope(scope)?),
        Some(_) => return Err(ApiError::bad("scope must be user or project")),
    };
    let project_override = match body.get("project_id") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(Value::String(project)) => Some(Some(project.clone())),
        Some(_) => return Err(ApiError::bad("project_id must be a registered Project ID")),
    };
    let enabled_override = match body.get("enabled") {
        None | Some(Value::Null) => None,
        Some(Value::Bool(enabled)) => Some(*enabled),
        Some(_) => return Err(ApiError::bad("enabled must be a boolean")),
    };
    let has_any_change = name_override.is_some()
        || description_override.is_some()
        || instructions_override.is_some()
        || slug_override.is_some()
        || scope_override.is_some()
        || project_override.is_some()
        || enabled_override.is_some()
        || parsed.is_some();
    if !has_any_change {
        return Err(ApiError::bad(
            "Agent Skill update requires at least one field or skill_md",
        ));
    }
    // Fields imported from `skill_md` fill only values the caller did not
    // override with structured fields. Name/description/slug/instructions
    // missing from the Markdown keep the stored value.
    let store = state.lock()?;
    store.conn().execute("BEGIN IMMEDIATE", [])?;
    let result = (|| -> ApiResult<Value> {
        let existing = store
            .query("SELECT * FROM agent_skills WHERE id=?1", [&skill_id])?
            .into_iter()
            .next()
            .ok_or_else(|| ApiError::missing("Agent Skill not found"))?;
        let previous_slug = existing["slug"].as_str().unwrap_or_default().to_owned();
        let previous_scope = existing["scope"].as_str().unwrap_or("user").to_owned();
        let previous_project = existing["project_id"].as_str().map(str::to_owned);
        let previous_enabled = existing["enabled"]
            .as_i64()
            .map(|value| value != 0)
            .unwrap_or(true);
        let previous_version = existing["version"].as_i64().unwrap_or(1).max(1);
        let name = name_override
            .or_else(|| parsed.as_ref().and_then(|parsed| parsed.name.clone()))
            .unwrap_or_else(|| existing["name"].as_str().unwrap_or_default().to_owned());
        let description = description_override
            .or_else(|| {
                parsed
                    .as_ref()
                    .and_then(|parsed| parsed.description.clone())
            })
            .unwrap_or_else(|| {
                existing["description"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned()
            });
        let instructions = instructions_override
            .or_else(|| {
                parsed
                    .as_ref()
                    .map(|parsed| parsed.instructions.clone())
                    .filter(|instructions| !instructions.trim().is_empty())
            })
            .unwrap_or_else(|| {
                existing["instructions"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned()
            });
        let name = validate_skill_name(&name)?;
        let description = validate_skill_description(&description)?;
        let instructions = validate_skill_instructions(&instructions)?;
        let slug = match slug_override
            .or_else(|| parsed.as_ref().and_then(|parsed| parsed.slug.clone()))
        {
            Some(slug) => normalize_slug(&slug)
                .ok_or_else(|| ApiError::bad("slug must match [a-z0-9][a-z0-9_-]{0,63}"))?,
            None => previous_slug.clone(),
        };
        let scope = scope_override.unwrap_or_else(|| previous_scope.clone());
        let project_input = match project_override {
            Some(project) => project,
            None if scope == "user" => None,
            None if scope == "project" => previous_project.clone(),
            None => previous_project.clone(),
        };
        let project_id = validate_project(&store, &scope, project_input.as_deref())?;
        let enabled = enabled_override.unwrap_or(previous_enabled);
        let duplicate = store.query(
            "SELECT id FROM agent_skills WHERE id<>?1 AND slug=?2 AND ((?3 IS NULL AND scope='user') OR (scope='project' AND project_id=?3)) LIMIT 1",
            params![skill_id, slug, project_id],
        )?;
        if !duplicate.is_empty() {
            return Err(ApiError::conflict(
                "skill_slug_conflict",
                "A Skill with this slug already exists in the same scope; choose a different slug",
            ));
        }
        let at = now();
        if store
            .conn()
            .execute(
                "UPDATE agent_skills SET slug=?1,name=?2,description=?3,instructions=?4,scope=?5,project_id=?6,enabled=?7,version=version+1,updated_at=?8 WHERE id=?9",
                params![slug, name, description, instructions, scope, project_id, enabled as i64, at, skill_id],
            )?
            != 1
        {
            return Err(ApiError::missing("Agent Skill not found"));
        }
        let changed_fields: Vec<&str> = [
            (previous_slug != slug).then_some("slug"),
            (previous_scope != scope).then_some("scope"),
            (previous_project != project_id).then_some("project_id"),
            (previous_enabled != enabled).then_some("enabled"),
        ]
        .into_iter()
        .flatten()
        .collect();
        store
            .audit(
                None,
                "client",
                "agent_skill.updated",
                &json!({
                    "skill_id": skill_id,
                    "slug": slug,
                    "scope": scope,
                    "project_id": project_id,
                    "previous_version": previous_version,
                    "version": previous_version + 1,
                    "enabled": enabled,
                    "changed_fields": changed_fields,
                    "authority_changed": false,
                    "grant_created": false,
                }),
            )
            .map_err(|_| {
                ApiError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "audit_write_failed",
                    "Agent Skill audit could not be written; the Skill update was rolled back.",
                )
            })?;
        skill_row(&store, &skill_id)
    })();
    let persisted = match result {
        Ok(persisted) => persisted,
        Err(error) => {
            store.conn().execute("ROLLBACK", [])?;
            return Err(error);
        }
    };
    if let Err(error) = store.conn().execute("COMMIT", []) {
        store.conn().execute("ROLLBACK", [])?;
        return Err(error.into());
    }
    Ok(Json(json!({
        "updated": true,
        "skill": persisted,
        "grant_created": false,
        "authority_changed": false,
    })))
}

pub(crate) async fn delete_agent_skill(
    AppState(state): AppState<Arc<State>>,
    axum::extract::Path(skill_id): axum::extract::Path<String>,
) -> ApiResult<Json<Value>> {
    let store = state.lock()?;
    store.conn().execute("BEGIN IMMEDIATE", [])?;
    let result = (|| -> ApiResult<Value> {
        let existing = store
            .query("SELECT * FROM agent_skills WHERE id=?1", [&skill_id])?
            .into_iter()
            .next()
            .ok_or_else(|| ApiError::missing("Agent Skill not found"))?;
        if store
            .conn()
            .execute("DELETE FROM agent_skills WHERE id=?1", [&skill_id])?
            != 1
        {
            return Err(ApiError::missing("Agent Skill not found"));
        }
        store
            .audit(
                None,
                "client",
                "agent_skill.deleted",
                &json!({
                    "skill_id": skill_id,
                    "slug": existing["slug"],
                    "scope": existing["scope"],
                    "project_id": existing["project_id"],
                    "authority_changed": false,
                    "grant_created": false,
                }),
            )
            .map_err(|_| {
                ApiError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "audit_write_failed",
                    "Agent Skill audit could not be written; the Skill deletion was rolled back.",
                )
            })?;
        Ok(json!({
            "deleted": true,
            "skill_id": skill_id,
            "grants_changed": false,
            "authority_changed": false,
        }))
    })();
    let output = match result {
        Ok(output) => output,
        Err(error) => {
            store.conn().execute("ROLLBACK", [])?;
            return Err(error);
        }
    };
    if let Err(error) = store.conn().execute("COMMIT", []) {
        store.conn().execute("ROLLBACK", [])?;
        return Err(error.into());
    }
    Ok(Json(output))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slug_normalization_and_derivation_follow_the_contract() {
        assert_eq!(normalize_slug("Code-Review"), Some("code-review".into()));
        assert_eq!(normalize_slug("/deploy_v2"), Some("deploy_v2".into()));
        assert_eq!(normalize_slug(" 9lives "), Some("9lives".into()));
        assert_eq!(normalize_slug("-bad"), None);
        assert_eq!(normalize_slug("has space"), None);
        assert_eq!(normalize_slug("中文"), None);
        assert_eq!(normalize_slug(&"a".repeat(65)), None);
        assert_eq!(derive_slug("Code Review & QA"), "code-review-qa");
        assert!(derive_slug("代码审查").starts_with("skill-"));
        let derived = derive_slug("代码审查");
        assert_eq!(derived.len(), "skill-".len() + 8);
        assert!(normalize_slug(&derived).is_some());
    }

    #[test]
    fn skill_md_parser_supports_single_line_and_multiline_frontmatter_and_round_trips() {
        let single = "---\nname: Code Review\nslug: code-review\ndescription: 审查代码变更并给出结论\n---\n\n# 步骤\n\n1. 先读 diff\n2. 指出风险\n";
        let parsed = parse_skill_md(single);
        assert_eq!(parsed.name.as_deref(), Some("Code Review"));
        assert_eq!(
            parsed.description.as_deref(),
            Some("审查代码变更并给出结论")
        );
        assert_eq!(parsed.slug.as_deref(), Some("code-review"));
        assert_eq!(parsed.instructions, "# 步骤\n\n1. 先读 diff\n2. 指出风险");

        let folded = "---\nname: \"PR Review\"\ndescription: >-\n  Review pull requests.\n  Focus on regressions\n  and missing tests.\nslug: pr-review\n---\n\nDo the review.\n";
        let parsed = parse_skill_md(folded);
        assert_eq!(parsed.name.as_deref(), Some("PR Review"));
        assert_eq!(
            parsed.description.as_deref(),
            Some("Review pull requests. Focus on regressions and missing tests.")
        );
        assert_eq!(parsed.slug.as_deref(), Some("pr-review"));
        assert_eq!(parsed.instructions, "Do the review.");

        let literal = "---\nname: Release\ndescription: |\n  第一行：发布检查\n  第二行：回滚方案\n---\n步骤一\n步骤二\n";
        let parsed = parse_skill_md(literal);
        assert_eq!(parsed.name.as_deref(), Some("Release"));
        assert_eq!(
            parsed.description.as_deref(),
            Some("第一行：发布检查\n第二行：回滚方案")
        );
        assert_eq!(parsed.slug, None);
        assert_eq!(parsed.instructions, "步骤一\n步骤二");

        // No frontmatter: a Markdown heading becomes the fallback name.
        let plain = "# Debugging Playbook\n\nReproduce first.\n";
        let parsed = parse_skill_md(plain);
        assert_eq!(parsed.name.as_deref(), Some("Debugging Playbook"));
        assert_eq!(parsed.description, None);
        assert_eq!(
            parsed.instructions,
            "# Debugging Playbook\n\nReproduce first."
        );
        // CRLF is normalized.
        let crlf = "---\r\nname: Win\r\ndescription: d\r\n---\r\nbody\r\n";
        let parsed = parse_skill_md(crlf);
        assert_eq!(parsed.name.as_deref(), Some("Win"));
        assert_eq!(parsed.instructions, "body");

        // Export -> parse round-trips single-line values and the body.
        let skill = json!({
            "name": "Code Review: strict",
            "slug": "code-review",
            "description": "Review: diff first",
            "instructions": "# Step\n\nRead the diff.\n"
        });
        let exported = export_skill_md(&skill);
        assert_eq!(
            exported,
            "---\nname: \"Code Review: strict\"\nslug: code-review\ndescription: \"Review: diff first\"\n---\n\n# Step\n\nRead the diff.\n"
        );
        let reparsed = parse_skill_md(&exported);
        assert_eq!(reparsed.name.as_deref(), Some("Code Review: strict"));
        assert_eq!(reparsed.slug.as_deref(), Some("code-review"));
        assert_eq!(reparsed.description.as_deref(), Some("Review: diff first"));
        assert_eq!(reparsed.instructions, "# Step\n\nRead the diff.");
    }

    #[test]
    fn credential_shaped_instructions_are_rejected_but_normal_wordings_are_allowed() {
        for bad in [
            "use key sk-1234567890abcdef1234",
            "export OPENAI_API_KEY=sk-proj-abcdefgh12345678",
            "token=abcd1234efgh5678",
            "-----BEGIN PRIVATE KEY-----abc",
            "AIzaSyA1234567890abcdefghij",
            "ghp_abcdefgh1234567890abcd",
        ] {
            assert!(store::contains_credential_value(bad), "{bad}");
        }
        for good in [
            "把 API token 放在环境变量里，不要写进仓库",
            "如果用户忘记 password，使用 password reset 流程",
            "Run pnpm test and check the auth middleware",
            "1. 先读 diff\n2. 指出风险\n3. 给出验证命令",
            "Use Bearer <token> only in the Authorization header",
        ] {
            assert!(!store::contains_credential_value(good), "{good}");
        }
    }
}
