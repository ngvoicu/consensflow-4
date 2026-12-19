//! Wrapper-flattening accessibility tree projection, pre-projection sensitivity redaction,
//! application-menu security filtering, and targeted `Find` match parsing (`T-1929` §3.1).

use std::collections::HashSet;

use cf_proto::{
    DesktopActionDisposition, DesktopErrorCode, DesktopNodeView, DesktopSurface, DESKTOP_DEFAULT_MAX_DEPTH,
    DESKTOP_DEFAULT_MAX_NODES, DESKTOP_FIND_DEFAULT_LIMIT, DESKTOP_FIND_MAX_LIMIT, DESKTOP_HARD_MAX_DEPTH,
    DESKTOP_HARD_MAX_NODES,
};
use serde_json::Value;

use super::agent_desktop::{
    clamp_chars, collect_projected_states, extract_validated_element_ref, is_sensitive_raw_node,
    qualify_snapshot_element_ref, str_field, string_list_field, verify_optional_snapshot_identity,
};
use super::handles::{is_safe_target_field, BoundElementMeta, BoundHandle, HandleScope, HandleStore};
use super::DesktopEngineError;

/// Default meaningful accessibility tree depth (`T-1929` §3.1.2).
pub const DEFAULT_MAX_DEPTH: usize = DESKTOP_DEFAULT_MAX_DEPTH as usize;
/// Hard ceiling on meaningful accessibility tree depth (`T-1929` §3.1.2).
pub const HARD_MAX_DEPTH: usize = DESKTOP_HARD_MAX_DEPTH as usize;
/// Default returned accessibility node count (`T-1929` §3.1.2).
pub const DEFAULT_MAX_NODES: usize = DESKTOP_DEFAULT_MAX_NODES as usize;
/// Hard ceiling on returned accessibility node count (`T-1929` §3.1.2).
pub const HARD_MAX_NODES: usize = DESKTOP_HARD_MAX_NODES as usize;
/// Raw JSON nesting guard before projection (`T-1929` §3.1.2).
pub const MAX_RAW_TREE_EDGES: usize = 48;
/// Maximum raw nodes examined across one snapshot before rejecting wholesale (`T-1929` §3.1.2).
pub const MAX_RAW_EXAMINED_NODES: usize = 8_192;
/// Target serialized reply size for `InspectWindow` and `Find` (`T-1929` §3.1.4).
pub const TARGET_SEMANTIC_REPLY_BYTES: usize = 48 * 1024;

const MAX_NODE_ROLE_CHARS: usize = 128;
const MAX_NODE_STRING_CHARS: usize = 256;
const MAX_NODE_VALUE_CHARS: usize = 512;
const MAX_NODE_TAGS: usize = 32;
const PROTECTED_PLACEHOLDER: &str = "[protected]";

struct ParsedNode {
    raw_ref: Option<String>,
    role: String,
    label: String,
    state: Vec<String>,
    actions: Vec<String>,
    value: Option<String>,
    protected: bool,
    children: Vec<ParsedNode>,
}

fn invalid_observation() -> DesktopEngineError {
    DesktopEngineError::new(
        DesktopErrorCode::InvalidRequest,
        DesktopActionDisposition::NotDelivered,
        "Desktop worker returned an invalid accessibility observation.",
    )
}

fn is_unproven(node: &Value) -> bool {
    node.get("identity_unproven").is_some_and(|v| v.as_bool() != Some(false) && !v.is_null())
}

fn clipped_tags(node: &Value) -> bool {
    ["available_actions", "actions", "states", "state"].iter().any(|key| {
        node.get(key).is_some_and(|value| match value {
            Value::Array(values) => {
                values.len() > MAX_NODE_TAGS
                    || values.iter().any(|tag| tag.as_str().is_some_and(|s| s.chars().count() > 64))
            }
            Value::String(tag) => tag.chars().count() > 64,
            _ => false,
        })
    })
}

pub(super) fn is_pressable_menu_item(role: &str, actions: &[String]) -> bool {
    matches!(role.to_ascii_lowercase().as_str(), "menuitem" | "axmenuitem")
        && actions.iter().any(|a| matches!(a.to_ascii_lowercase().as_str(), "click" | "press" | "axpress"))
}

fn disabled(node: &Value) -> bool {
    node.get("disabled").and_then(Value::as_bool) == Some(true)
        || node.get("enabled").and_then(Value::as_bool) == Some(false)
        || ["state", "states"].into_iter().any(|key| {
            node.get(key).is_some_and(|s| {
                s.as_str() == Some("disabled")
                    || s.as_array().is_some_and(|states| states.iter().any(|tag| tag.as_str() == Some("disabled")))
            })
        })
}

fn boundary(node: &Value) -> bool {
    node.get("subtree_truncated").and_then(Value::as_bool) == Some(true)
        || node.get("complete").and_then(Value::as_bool) == Some(false)
        || node
            .get("children_count")
            .and_then(Value::as_u64)
            .is_some_and(|n| n > node.get("children").and_then(Value::as_array).map_or(0, |c| c.len() as u64))
}

// AppKit exposes menubar → title → menu → item. Only complete leaf
// items on that path may be invoked. A flat find needs explicit proof
// from the helper that it checked the entire path before selection.
fn menu_leaf(node: &Value) -> bool {
    node.get("role").and_then(Value::as_str) == Some("menuitem")
        && !is_unproven(node)
        && !boundary(node)
        && node.get("children_count").is_none_or(|v| v.as_u64() == Some(0))
        && node.get("children").is_none_or(|v| v.as_array().is_some_and(Vec::is_empty))
}

fn snapshot_identity(
    root: &Value,
    payload: &Value,
    bound: &BoundHandle,
    surface: DesktopSurface,
) -> Result<Option<String>, DesktopEngineError> {
    let mut snapshot = None;
    for obj in [root, payload] {
        verify_optional_snapshot_identity(obj, bound)?;
        for field in ["snapshotId", "snapshot_id"] {
            if let Some(raw) = obj.get(field).filter(|v| !v.is_null()) {
                let id = raw.as_str().filter(|v| is_safe_target_field(v)).ok_or_else(invalid_observation)?;
                if snapshot.as_deref().is_some_and(|prior| prior != id) {
                    return Err(invalid_observation());
                }
                snapshot = Some(id.to_owned());
            }
        }
        if surface != DesktopSurface::Window
            && str_field(obj, &["app", "appName", "app_name"])
                .is_some_and(|name| !name.eq_ignore_ascii_case(&bound.app_or_window))
        {
            return Err(DesktopEngineError::new(
                DesktopErrorCode::StaleTarget,
                DesktopActionDisposition::NotDelivered,
                "Desktop menu owner changed. List windows again.",
            ));
        }
    }
    Ok(snapshot)
}

// Count a conservative upper bound for the final serialized node before minting
// a handle. Reserve room for envelope, target label and truncation reason.
const NODE_BYTES: usize = TARGET_SEMANTIC_REPLY_BYTES - 2048;
fn fit_node(node: &mut ParsedNode, remaining: &mut usize) -> bool {
    let cost = serde_json::to_vec(&(&node.role, &node.label, &node.state, &node.actions, &node.value))
        .map_or(usize::MAX, |v| v.len() + 96 + if node.raw_ref.is_some() { 56 } else { 0 });
    if cost > *remaining {
        *remaining = 0;
        return false;
    }
    *remaining -= cost;
    node.children.retain_mut(|child| *remaining > 0 && fit_node(child, remaining));
    true
}

/// Validates every node across the COMPLETE raw JSON tree before projection or `HandleStore`
/// mutation (`T-1929` §3.1.2–3.1.3):
/// - enforces `MAX_RAW_TREE_EDGES` (48) and `MAX_RAW_EXAMINED_NODES` (8,192);
/// - validates ref syntax, snapshot alignment, and uniqueness after qualification across the
///   entire tree including tail nodes past `max_depth` / `max_nodes`.
pub fn validate_full_tree_refs_and_bounds(
    root_json: &Value,
    helper_snapshot_id: &str,
    bound: &BoundHandle,
) -> Result<(), DesktopEngineError> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut examined: usize = 0;
    let mut stack: Vec<(&Value, usize)> = vec![(root_json, 0)];

    while let Some((node, edge_depth)) = stack.pop() {
        if edge_depth > MAX_RAW_TREE_EDGES {
            return Err(DesktopEngineError::new(
                DesktopErrorCode::InvalidRequest,
                DesktopActionDisposition::NotDelivered,
                "Desktop accessibility tree exceeded the raw nesting depth limit; use find or inspect with rootHandle.",
            ));
        }
        examined += 1;
        if examined > MAX_RAW_EXAMINED_NODES {
            return Err(DesktopEngineError::new(
                DesktopErrorCode::InvalidRequest,
                DesktopActionDisposition::NotDelivered,
                "Desktop accessibility tree exceeded the examined node limit; use find or inspect with rootHandle.",
            ));
        }
        if !node.is_object() {
            return Err(DesktopEngineError::new(
                DesktopErrorCode::InvalidRequest,
                DesktopActionDisposition::NotDelivered,
                "Desktop worker returned a non-object accessibility tree node.",
            ));
        }
        verify_optional_snapshot_identity(node, bound)?;
        if node.get("children").is_some_and(|v| !v.is_array())
            || ["snapshotId", "snapshot_id"]
                .iter()
                .any(|key| node.get(*key).is_some_and(|v| v.as_str() != Some(helper_snapshot_id)))
        {
            return Err(invalid_observation());
        }
        if let Some(tok) = extract_validated_element_ref(node)? {
            let qualified = qualify_snapshot_element_ref(
                helper_snapshot_id,
                &tok,
                DesktopErrorCode::InvalidRequest,
                "Desktop worker returned an invalid or cross-snapshot element reference.",
            )?;
            if !seen.insert(qualified) {
                return Err(DesktopEngineError::new(
                    DesktopErrorCode::InvalidRequest,
                    DesktopActionDisposition::NotDelivered,
                    "Desktop worker returned duplicate or ambiguous element references in window tree.",
                ));
            }
        }
        if let Some(children) = node.get("children").and_then(Value::as_array) {
            for child in children.iter().rev() {
                stack.push((child, edge_depth + 1));
            }
        }
    }
    Ok(())
}

/// Parses, filters, projects (with transparent wrapper flattening), and atomically mints
/// opaque handles for an `InspectWindow` response (`T-1929` §3.1).
#[allow(clippy::too_many_arguments)]
pub fn parse_snapshot_tree(
    handles: &HandleStore,
    scope: &HandleScope,
    bound_window: Option<&BoundHandle>,
    surface: DesktopSurface,
    root_val: &Value,
    payload: &Value,
    max_depth: usize,
    max_nodes: usize,
) -> Result<(DesktopNodeView, bool, Option<String>), DesktopEngineError> {
    let identity_unproven = is_unproven(payload) || is_unproven(root_val);
    let mut truncated = payload.get("truncated").and_then(Value::as_bool).unwrap_or(false)
        || payload.get("complete").and_then(Value::as_bool) == Some(false)
        || identity_unproven;
    // Never trust arbitrary raw incomplete-reason strings blindly; map/sanitize to fixed words.
    let mut reason = if identity_unproven {
        Some("window identity could not be fully verified".to_owned())
    } else if truncated {
        Some("accessibility snapshot was incomplete".to_owned())
    } else {
        None
    };

    let Some(root_json) =
        payload.get("root").or_else(|| payload.get("tree")).or_else(|| payload.get("node")).filter(|v| v.is_object())
    else {
        return Err(DesktopEngineError::new(
            DesktopErrorCode::InvalidRequest,
            DesktopActionDisposition::NotDelivered,
            "Desktop worker omitted accessibility tree in response.",
        ));
    };

    let Some(bound) = bound_window else {
        return Err(DesktopEngineError::new(
            DesktopErrorCode::StaleTarget,
            DesktopActionDisposition::NotDelivered,
            "Desktop target handle is stale or invalid; list windows or inspect the window again.",
        ));
    };

    let helper_snapshot_id = snapshot_identity(root_val, payload, bound, surface)?.ok_or_else(invalid_observation)?;
    validate_full_tree_refs_and_bounds(root_json, &helper_snapshot_id, bound)?;
    if surface != DesktopSurface::Window
        && (identity_unproven
            || is_sensitive_raw_node(root_json)
            || is_unproven(root_json)
            || !matches!(root_json.get("role").and_then(Value::as_str), Some("menu" | "menubar"))
            || root_json.get("children").and_then(Value::as_array).is_none_or(Vec::is_empty)
            || !str_field(payload, &["app", "appName", "app_name"])
                .is_some_and(|name| name.eq_ignore_ascii_case(&bound.app_or_window)))
    {
        return Err(DesktopEngineError::new(
            DesktopErrorCode::StaleTarget,
            DesktopActionDisposition::NotDelivered,
            "The application menu is unavailable or its owner could not be verified.",
        ));
    }

    let mut nodes_left = max_nodes.clamp(1, HARD_MAX_NODES);
    let mut ctx = ProjectCtx {
        helper_snapshot_id: &helper_snapshot_id,
        surface,
        allow_action_handles: !identity_unproven,
        nodes_left: &mut nodes_left,
        truncated: &mut truncated,
        reason: &mut reason,
    };
    let mut parsed_root = project_node(root_json, 0, max_depth.clamp(1, HARD_MAX_DEPTH), &mut ctx)?;
    let mut budget = NODE_BYTES;
    if !fit_node(&mut parsed_root, &mut budget) {
        return Err(invalid_observation());
    }
    if budget == 0 {
        truncated = true;
        reason = Some("accessibility tree reached the reply size limit".to_owned());
    }

    // Replace active window observation atomically, invalidating all prior element & frame handles.
    let bound_snapshot =
        handles.begin_window_snapshot(scope, &bound.pid_birth_tag, &bound.window_id, &helper_snapshot_id)?;

    let mint_ctx = TreeMintCtx { handles, scope, surface, window: bound, snapshot: &bound_snapshot };
    let root = mint_parsed_node(parsed_root, &mint_ctx);
    Ok((root, truncated, reason))
}

/// Parses, validates, redacts, and atomically updates handles for a `Find` response (`T-1929`
/// §3.1.5–3.1.6). Always replaces prior window observations even when matches are empty or no
/// `snapshotId` is returned. Protected matches are silently omitted without leaking raw counts.
#[allow(clippy::too_many_arguments)]
pub fn parse_find_matches(
    handles: &HandleStore,
    scope: &HandleScope,
    bound_window: Option<&BoundHandle>,
    surface: DesktopSurface,
    root_val: &Value,
    payload: &Value,
    limit: Option<u8>,
) -> Result<(Vec<DesktopNodeView>, bool, Option<String>), DesktopEngineError> {
    let Some(bound) = bound_window else {
        return Err(DesktopEngineError::new(
            DesktopErrorCode::StaleTarget,
            DesktopActionDisposition::NotDelivered,
            "Desktop target handle is stale or invalid; list windows or inspect the window again.",
        ));
    };

    let helper_snapshot_id = snapshot_identity(root_val, payload, bound, surface)?;

    let raw_items = payload
        .get("matches")
        .or_else(|| payload.get("elements"))
        .or_else(|| payload.get("items"))
        .or_else(|| payload.as_array().map(|_| payload))
        .and_then(Value::as_array)
        .ok_or_else(|| {
            DesktopEngineError::new(
                DesktopErrorCode::InvalidRequest,
                DesktopActionDisposition::NotDelivered,
                "Desktop worker omitted find matches in response.",
            )
        })?;

    if raw_items.len() > MAX_RAW_EXAMINED_NODES {
        return Err(DesktopEngineError::new(
            DesktopErrorCode::InvalidRequest,
            DesktopActionDisposition::NotDelivered,
            "Desktop find returned too many matches; narrow the role or name query.",
        ));
    }

    let identity_unproven = is_unproven(payload) || is_unproven(root_val);
    let cap =
        limit.map_or(DESKTOP_FIND_DEFAULT_LIMIT as usize, |l| usize::from(l).clamp(1, DESKTOP_FIND_MAX_LIMIT as usize));
    let mut truncated = payload.get("truncated").and_then(Value::as_bool).unwrap_or(false)
        || payload.get("complete").and_then(Value::as_bool) == Some(false)
        || identity_unproven;
    let mut reason = if truncated { Some("find results were truncated".to_owned()) } else { None };

    // Validate ALL raw matches BEFORE mutating `HandleStore`.
    let mut seen_refs: HashSet<String> = HashSet::new();
    let mut validated: Vec<ParsedNode> = Vec::new();
    for item in raw_items {
        if !item.is_object() {
            return Err(DesktopEngineError::new(
                DesktopErrorCode::InvalidRequest,
                DesktopActionDisposition::NotDelivered,
                "Desktop worker returned a non-object find match.",
            ));
        }
        verify_optional_snapshot_identity(item, bound)?;
        if item.get("children").is_some()
            || ["snapshot_id", "snapshotId"]
                .iter()
                .any(|k| item.get(*k).is_some_and(|v| v.as_str() != helper_snapshot_id.as_deref()))
        {
            return Err(invalid_observation());
        }
        let raw_tok = extract_validated_element_ref(item)?;
        let qualified = match (raw_tok, helper_snapshot_id.as_deref()) {
            (Some(tok), Some(sid)) => {
                let q = qualify_snapshot_element_ref(
                    sid,
                    &tok,
                    DesktopErrorCode::InvalidRequest,
                    "Desktop worker returned an invalid or cross-snapshot element reference.",
                )?;
                if !seen_refs.insert(q.clone()) {
                    return Err(DesktopEngineError::new(
                        DesktopErrorCode::InvalidRequest,
                        DesktopActionDisposition::NotDelivered,
                        "Desktop worker returned duplicate or ambiguous element references in find matches.",
                    ));
                }
                Some(q)
            }
            // Ref present without a snapshotId -> cannot safely address; treat as display-only or reject.
            (Some(_), None) => return Err(invalid_observation()),
            (None, _) => None,
        };

        // Drop protected hits completely (never leak raw counts, paths, values, or handles!).
        if is_sensitive_raw_node(item) || item.get("cf4_safe").and_then(Value::as_bool) != Some(true) {
            continue;
        }
        let raw_label = str_field(item, &["label", "name", "title"]).unwrap_or_default();
        if surface != DesktopSurface::Window
            && (surface != DesktopSurface::Menubar
                || item.get("cf4_menu_leaf").and_then(Value::as_bool) != Some(true)
                || !menu_leaf(item)
                || is_excluded_menu_item(&raw_label, item))
        {
            continue;
        }
        if contains_private_path(&raw_label) {
            continue;
        }

        if validated.len() >= cap {
            truncated = true;
            if reason.is_none() {
                reason = Some(format!("find results truncated at {cap} matches"));
            }
            continue;
        }

        let raw_role = str_field(item, &["role"]).unwrap_or_else(|| "unknown".to_owned());
        let role = clamp_chars(&raw_role, MAX_NODE_ROLE_CHARS);
        let label = clamp_chars(&raw_label, MAX_NODE_STRING_CHARS);
        let state = extract_states(item);
        let actions = string_list_field(item, &["available_actions", "actions"], MAX_NODE_TAGS, 64);
        let interactive = item.get("interactive").and_then(Value::as_bool) == Some(true) && !is_unproven(item);
        if raw_role != role || raw_label != label || clipped_tags(item) || boundary(item) || is_unproven(item) {
            truncated = true;
            reason.get_or_insert_with(|| "find results were incomplete".to_owned());
        }
        let allowed = !identity_unproven
            && interactive
            && !disabled(item)
            && (surface == DesktopSurface::Window || is_pressable_menu_item(&role, &actions));
        let raw_ref = if allowed { qualified } else { None };
        validated.push(ParsedNode {
            raw_ref,
            role,
            label,
            state,
            actions,
            value: None, // Find never exposes raw control values (`T-1929` §3.1.5).
            protected: false,
            children: Vec::new(),
        });
    }

    let mut budget = NODE_BYTES;
    validated.retain_mut(|node| budget > 0 && fit_node(node, &mut budget));
    if budget == 0 {
        truncated = true;
        reason = Some("find reached the reply size limit".to_owned());
    }

    // Atomically replace prior window observation EVEN when matches are empty or snapshotId is absent!
    let (obs_gen, bound_snap_id) = handles.begin_window_observation(
        scope,
        &bound.pid_birth_tag,
        &bound.window_id,
        helper_snapshot_id.as_deref(),
    )?;

    let snapshot = (obs_gen, bound_snap_id.unwrap_or_default());
    let ctx = TreeMintCtx { handles, scope, surface, window: bound, snapshot: &snapshot };
    let out = validated.into_iter().map(|n| mint_parsed_node(n, &ctx)).collect();
    Ok((out, truncated, reason))
}

struct ProjectCtx<'a> {
    helper_snapshot_id: &'a str,
    surface: DesktopSurface,
    allow_action_handles: bool,
    nodes_left: &'a mut usize,
    truncated: &'a mut bool,
    reason: &'a mut Option<String>,
}

/// Projects one raw node (which is NOT flattened away — e.g. root or meaningful node).
fn project_node(
    node: &Value,
    raw_depth: usize,
    depth_left: usize,
    ctx: &mut ProjectCtx<'_>,
) -> Result<ParsedNode, DesktopEngineError> {
    *ctx.nodes_left = ctx.nodes_left.saturating_sub(1);

    // Pre-projection redaction on COMPLETE UNTRUNCATED raw node (`T-1929` §3.1.3).
    let raw_label = str_field(node, &["label", "name", "title"]).unwrap_or_default();
    if is_sensitive_raw_node(node) || contains_private_path(&raw_label) {
        return Ok(ParsedNode {
            raw_ref: None,
            role: "protected".to_owned(),
            label: PROTECTED_PLACEHOLDER.to_owned(),
            state: vec!["protected".to_owned()],
            actions: Vec::new(),
            value: None,
            protected: true,
            children: Vec::new(),
        });
    }

    let raw_role = str_field(node, &["role"]).unwrap_or_else(|| "unknown".to_owned());
    let role = clamp_chars(&raw_role, MAX_NODE_ROLE_CHARS);
    let label = clamp_chars(&raw_label, MAX_NODE_STRING_CHARS);
    let state = extract_states(node);
    let actions = string_list_field(node, &["available_actions", "actions"], MAX_NODE_TAGS, 64);

    let allowed = ctx.allow_action_handles;
    ctx.allow_action_handles &= !is_unproven(node);
    if boundary(node) || clipped_tags(node) || is_unproven(node) || raw_label != label || role != raw_role {
        *ctx.truncated = true;
        if ctx.reason.is_none() {
            *ctx.reason = Some("accessibility subtree truncated by desktop engine".to_owned());
        }
    }

    let value = str_field(node, &["value"])
        .filter(|v| ctx.surface == DesktopSurface::Window && !contains_private_path(v))
        .map(|v| {
            if v.chars().count() > MAX_NODE_VALUE_CHARS {
                *ctx.truncated = true;
                if ctx.reason.is_none() {
                    *ctx.reason = Some("accessibility tree value truncated to safe bound".to_owned());
                }
            }
            clamp_chars(&v, MAX_NODE_VALUE_CHARS)
        });

    // A container which opens another menu needs separate visible-input evidence.
    let can_invoke = ctx.surface == DesktopSurface::Window
        || (ctx.surface == DesktopSurface::Menubar && raw_depth == 3 && is_pressable_menu_item(&role, &actions));
    let raw_ref = if can_invoke && !disabled(node) && ctx.allow_action_handles {
        match extract_validated_element_ref(node)? {
            Some(tok) => {
                let qualified = qualify_snapshot_element_ref(
                    ctx.helper_snapshot_id,
                    &tok,
                    DesktopErrorCode::InvalidRequest,
                    "Desktop worker returned an invalid or cross-snapshot element reference.",
                )?;
                Some(qualified)
            }
            None => None,
        }
    } else {
        None
    };

    let mut children = Vec::new();
    if let Some(raw_children) = node.get("children").and_then(Value::as_array) {
        if !raw_children.is_empty() {
            // The first actual title is the system menu in every locale.
            // Non-menu siblings can precede it and have no trusted ancestry.
            let visible = if ctx.surface == DesktopSurface::Menubar && raw_depth == 0 {
                let apple = raw_children
                    .iter()
                    .position(|node| node.get("role").and_then(Value::as_str) == Some("menuitem"))
                    .ok_or_else(invalid_observation)?;
                &raw_children[apple + 1..]
            } else {
                raw_children
            };
            project_children(visible, raw_depth + 1, depth_left, ctx, &mut children)?;
        }
    }

    ctx.allow_action_handles = allowed;
    Ok(ParsedNode { raw_ref, role, label, state, actions, value, protected: false, children })
}

/// Projects `raw_children` in source order, flattening anonymous, actionless, valueless,
/// unprotected transparent wrapper groups WITHOUT consuming meaningful depth or output node
/// budget (`T-1929` §3.1.2–§3.1.3), and filtering excluded system/private menu branches!
fn project_children(
    raw_children: &[Value],
    raw_depth: usize,
    depth_left: usize,
    ctx: &mut ProjectCtx<'_>,
    out: &mut Vec<ParsedNode>,
) -> Result<(), DesktopEngineError> {
    for child in raw_children {
        if ctx.surface != DesktopSurface::Window {
            let child_label = str_field(child, &["label", "name", "title"]).unwrap_or_default();
            // Do not flatten unknown wrappers in menus. A malformed branch,
            // status extra, or submenu can contain localized private labels.
            let role = child.get("role").and_then(Value::as_str);
            let expected = ctx.surface == DesktopSurface::Menubar
                && match raw_depth {
                    1 => {
                        role == Some("menuitem")
                            && !boundary(child)
                            && matches!(child.get("children").and_then(Value::as_array).map(Vec::as_slice),
                            Some([menu]) if menu.get("role").and_then(Value::as_str) == Some("menu"))
                    }
                    2 => role == Some("menu"),
                    3 => menu_leaf(child),
                    _ => false,
                };
            if !expected || is_unproven(child) || is_excluded_menu_item(&child_label, child) {
                *ctx.truncated = true;
                ctx.reason.get_or_insert_with(|| "Only verified application menu items are shown.".to_owned());
                continue;
            }
        }

        if is_transparent_wrapper(child) {
            if let Some(grandchildren) = child.get("children").and_then(Value::as_array) {
                if !grandchildren.is_empty() {
                    // Splice children at the SAME meaningful `depth_left` without decrementing
                    // `nodes_left` or `depth_left`!
                    project_children(grandchildren, raw_depth + 1, depth_left, ctx, out)?;
                }
            }
            // Empty leaf meeting transparent-wrapper criteria is dropped cleanly (`T-1929` §3.1.3).
            continue;
        }

        if depth_left == 0 {
            *ctx.truncated = true;
            if ctx.reason.is_none() {
                *ctx.reason = Some("accessibility tree truncated at max_depth".to_owned());
            }
            break;
        }
        if *ctx.nodes_left == 0 {
            *ctx.truncated = true;
            if ctx.reason.is_none() {
                *ctx.reason = Some("accessibility tree truncated at max_nodes".to_owned());
            }
            break;
        }
        out.push(project_node(child, raw_depth, depth_left - 1, ctx)?);
    }
    Ok(())
}

/// Splice only neutral groups. Unrecognized fields may carry semantic state,
/// so retain such groups, even if they have no label or AX action.
fn is_transparent_wrapper(node: &Value) -> bool {
    let Some(fields) = node.as_object() else {
        return false;
    };
    if !node.get("role").and_then(Value::as_str).is_some_and(|r| r.eq_ignore_ascii_case("group") || r == "AXGroup")
        || is_sensitive_raw_node(node)
        || boundary(node)
        || is_unproven(node)
    {
        return false;
    }
    fields.iter().all(|(key, value)| {
        value.is_null()
            || match key.as_str() {
                "role" | "children" | "children_count" | "bounds" => true,
                "name" | "label" | "title" | "value" | "description" | "hint" => value.as_str() == Some(""),
                "available_actions" | "actions" | "dom_classes" => value.as_array().is_some_and(Vec::is_empty),
                "states" | "state" => value.as_array().is_some_and(|states| {
                    states.iter().all(|s| matches!(s.as_str(), Some("enabled" | "visible" | "showing")))
                }),
                "focused" | "disabled" | "selected" | "interactive" | "subtree_truncated" | "identity_unproven" => {
                    value.as_bool() == Some(false)
                }
                "complete" => value.as_bool() == Some(true),
                _ => false,
            }
    })
}

/// Excludes system/Apple menus, status bar extras, Services, and Recent Documents branches
/// before minting refs (`T-1929` §3.1.7).
pub(crate) fn is_excluded_menu_item(label: &str, node: &Value) -> bool {
    let trimmed = label.trim();
    let lower = trimmed.to_ascii_lowercase();
    if trimmed == ""
        || lower == "apple"
        || lower == "services"
        || lower == "open recent"
        || lower == "recent items"
        || lower == "recent documents"
        || lower == "recent files"
        || lower == "recent projects"
        || lower == "open recent…"
        || lower == "open recent..."
    {
        return true;
    }
    let role = str_field(node, &["role"]).unwrap_or_default().to_ascii_lowercase();
    let subrole = str_field(node, &["subrole", "subRole", "axSubrole"]).unwrap_or_default().to_ascii_lowercase();
    if role.contains("menubarextra")
        || subrole.contains("menubarextra")
        || subrole.contains("systemextra")
        || subrole.contains("statusitem")
    {
        return true;
    }
    false
}

/// Detects filesystem paths or home-dir paths in menu labels/shortcuts (`T-1929` §3.1.3).
pub(crate) fn contains_private_path(text: &str) -> bool {
    text.starts_with('/')
        || text.contains("/Users/")
        || text.contains("/home/")
        || text.contains("~/")
        || text.contains("file://")
        || text.contains(":\\Users\\")
}

fn extract_states(node: &Value) -> Vec<String> {
    let mut state = collect_projected_states(node, MAX_NODE_TAGS, 64);
    for (flag_key, state_name) in [
        ("protected", "protected"),
        ("isProtected", "protected"),
        ("is_protected", "protected"),
        ("secure", "secure"),
        ("isSecure", "secure"),
        ("is_secure", "secure"),
        ("password", "password"),
        ("isPassword", "password"),
        ("is_password", "password"),
        ("masked", "masked"),
        ("isMasked", "masked"),
        ("is_masked", "masked"),
        ("hidden", "hidden"),
        ("isHidden", "hidden"),
        ("is_hidden", "hidden"),
        ("secret", "secret"),
        ("isSecret", "secret"),
        ("is_secret", "secret"),
        ("sensitive", "sensitive"),
        ("isSensitive", "sensitive"),
        ("is_sensitive", "sensitive"),
        ("focused", "focused"),
        ("disabled", "disabled"),
    ] {
        if node.get(flag_key).and_then(Value::as_bool) == Some(true)
            && !state.iter().any(|s| s.eq_ignore_ascii_case(state_name))
        {
            state.push(state_name.to_owned());
        }
    }
    state.truncate(MAX_NODE_TAGS);
    state
}

struct TreeMintCtx<'a> {
    handles: &'a HandleStore,
    scope: &'a HandleScope,
    surface: DesktopSurface,
    window: &'a BoundHandle,
    snapshot: &'a (u64, String),
}

fn mint_parsed_node(node: ParsedNode, ctx: &TreeMintCtx<'_>) -> DesktopNodeView {
    let handle = match node.raw_ref {
        Some(raw_ref) if !node.protected => ctx.handles.mint_element(
            ctx.scope,
            ctx.window,
            ctx.snapshot.clone(),
            raw_ref,
            BoundElementMeta {
                surface: ctx.surface,
                role: node.role.clone(),
                actions: node.actions.clone(),
                protected: false,
            },
        ),
        _ => String::new(),
    };
    let children = node.children.into_iter().map(|c| mint_parsed_node(c, ctx)).collect();
    DesktopNodeView {
        handle,
        role: node.role,
        label: node.label,
        state: node.state,
        actions: node.actions,
        value: node.value,
        children,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::handles::HandleKind;

    fn test_scope() -> HandleScope {
        HandleScope { host_id: "h1".into(), boot_id: "b1".into(), lease_generation: 1, controller_epoch: 1 }
    }

    fn nested_wrappers(depth: usize, leaf: Value) -> Value {
        let mut cur = leaf;
        for _ in 0..depth {
            cur = serde_json::json!({
                "role": "group",
                "states": ["enabled"],
                "children": [cur]
            });
        }
        cur
    }

    #[test]
    fn flattens_24_and_40_anonymous_electron_wrappers_at_default_depth_16() {
        for wrappers in [14usize, 24, 40] {
            let handles = HandleStore::new();
            let scope = test_scope();
            let win_h = handles.mint(
                &scope,
                HandleKind::Window,
                "42:100".into(),
                "w-1".into(),
                "Antigravity".into(),
                None,
                "w-1".into(),
            );
            let bound = handles.resolve(&scope, HandleKind::Window, &win_h).unwrap();

            let deep_btn = serde_json::json!({
                "ref_id": "@snap1:e9",
                "role": "button",
                "name": "Usage Model Quota",
                "states": ["enabled"],
                "available_actions": ["press"]
            });
            let payload = serde_json::json!({
                "snapshot_id": "snap1",
                "complete": true,
                "tree": {
                    "ref_id": "@snap1:e1",
                    "role": "window",
                    "name": "Antigravity",
                    "children": [
                        { "role": "group", "children": [] }, // empty transparent leaf dropped
                        nested_wrappers(wrappers, deep_btn)
                    ]
                }
            });

            let (root, truncated, _) = parse_snapshot_tree(
                &handles,
                &scope,
                Some(&bound),
                DesktopSurface::Window,
                &payload,
                &payload,
                DEFAULT_MAX_DEPTH,
                DEFAULT_MAX_NODES,
            )
            .unwrap();
            assert!(!truncated, "wrappers={wrappers} must not truncate at default depth 16");
            assert_eq!(root.children.len(), 1, "wrappers={wrappers}: empty leaf dropped, deep button hoisted");
            assert_eq!(root.children[0].label, "Usage Model Quota");
            assert_eq!(root.children[0].role, "button");
            assert!(HandleStore::looks_like_opaque_handle(&root.children[0].handle));
        }
    }

    #[test]
    fn rejects_raw_tree_exceeding_48_edges_before_minting_any_handles() {
        let handles = HandleStore::new();
        let scope = test_scope();
        let win_h =
            handles.mint(&scope, HandleKind::Window, "42:100".into(), "w-1".into(), "App".into(), None, "w-1".into());
        let bound = handles.resolve(&scope, HandleKind::Window, &win_h).unwrap();
        let deep = nested_wrappers(50, serde_json::json!({"ref_id": "@s1:e2", "role": "button", "name": "TooDeep"}));
        let payload = serde_json::json!({
            "snapshot_id": "s1",
            "tree": { "ref_id": "@s1:e1", "role": "window", "name": "App", "children": [deep] }
        });
        let err = parse_snapshot_tree(
            &handles,
            &scope,
            Some(&bound),
            DesktopSurface::Window,
            &payload,
            &payload,
            DEFAULT_MAX_DEPTH,
            DEFAULT_MAX_NODES,
        )
        .unwrap_err();
        assert_eq!(err.code, DesktopErrorCode::InvalidRequest);
        assert_eq!(handles.len(), 1, "only window handle exists; zero element handles minted");
    }

    #[test]
    fn contradictory_or_duplicate_tail_mints_nothing_even_past_the_output_limit() {
        let handles = HandleStore::new();
        let scope = test_scope();
        let token = handles.mint_window(&scope, "42:100".into(), "w-1".into(), "App".into(), None);
        let bound = handles.resolve(&scope, HandleKind::Window, &token).unwrap();
        for tail in [
            serde_json::json!({"ref_id":"@s:e1","role":"password"}),
            serde_json::json!({"ref_id":"@s:e2","ref":"@s:e3"}),
            serde_json::json!({"snapshotId":"s","snapshot_id":"stale"}),
            serde_json::json!({"windowId":"w-1","window":{"id":"w-2"}}),
            serde_json::json!({"window":{"id":"w-1","pid":42,"process_instance":"other"}}),
            serde_json::json!({"pidBirthTag":"42:100","pid_birth_tag":"99:100"}),
            serde_json::json!({"pidBirthTag":"42:100","pid":99}),
        ] {
            let payload = serde_json::json!({"snapshot_id":"s","tree":{"role":"window","children":[
                {"ref_id":"@s:e1","role":"button"},tail
            ]}});
            assert!(parse_snapshot_tree(
                &handles,
                &scope,
                Some(&bound),
                DesktopSurface::Window,
                &payload,
                &payload,
                16,
                2
            )
            .is_err());
            assert_eq!(handles.len(), 1);
        }
    }

    #[test]
    fn clipped_tree_mints_only_retained_controls_and_disables_unproven_subtrees() {
        let handles = HandleStore::new();
        let scope = test_scope();
        let token = handles.mint_window(&scope, "42:100".into(), "w-1".into(), "App".into(), None);
        let bound = handles.resolve(&scope, HandleKind::Window, &token).unwrap();
        let mut children = vec![
            serde_json::json!({"role":"group","identity_unproven":"missing","children":[
                {"role":"button","name":"Unsafe","ref_id":"@s:e1"}]}),
            serde_json::json!({"role":"button","name":"Disabled","ref_id":"@s:e2","states":["disabled"]}),
        ];
        for i in 3..250 {
            children.push(serde_json::json!({"role":"button","ref_id":format!("@s:e{i}"),"name":"例".repeat(260)}));
        }
        let payload = serde_json::json!({"snapshot_id":"s","tree":{"role":"window","children":children}});
        let (root, truncated, reason) =
            parse_snapshot_tree(&handles, &scope, Some(&bound), DesktopSurface::Window, &payload, &payload, 16, 512)
                .unwrap();
        assert!(truncated && reason.is_some());
        assert!(root.children[0].children[0].handle.is_empty());
        assert!(root.children[1].handle.is_empty());
        assert!(root.children.len() < children.len());
        assert!(serde_json::to_vec(&root).unwrap().len() < TARGET_SEMANTIC_REPLY_BYTES);
        assert_eq!(handles.len(), root.children.len() - 1);
    }

    #[test]
    fn protected_nodes_suppress_descendants_value_label_and_handle() {
        let handles = HandleStore::new();
        let scope = test_scope();
        let win_h =
            handles.mint(&scope, HandleKind::Window, "42:100".into(), "w-1".into(), "App".into(), None, "w-1".into());
        let bound = handles.resolve(&scope, HandleKind::Window, &win_h).unwrap();
        let payload = serde_json::json!({
            "snapshot_id": "s1",
            "tree": {
                "ref_id": "@s1:e1",
                "role": "window",
                "name": "Auth",
                "children": [{
                    "ref_id": "@s1:e2",
                    "role": "AXSecureTextField",
                    "name": "MY_PASSWORD_DERIVED_NAME",
                    "value": "SUPER_SECRET_PW",
                    "available_actions": ["press"],
                    "children": [{ "ref_id": "@s1:e3", "role": "text", "name": "CHILD_SECRET" }]
                }]
            }
        });
        let (root, _, _) = parse_snapshot_tree(
            &handles,
            &scope,
            Some(&bound),
            DesktopSurface::Window,
            &payload,
            &payload,
            DEFAULT_MAX_DEPTH,
            DEFAULT_MAX_NODES,
        )
        .unwrap();
        let pw = &root.children[0];
        assert!(pw.handle.is_empty(), "protected node must not mint an executable handle");
        assert_eq!(pw.label, PROTECTED_PLACEHOLDER);
        assert_eq!(pw.value, None);
        assert!(pw.actions.is_empty());
        assert!(pw.children.is_empty());
        let wire = serde_json::to_string(&root).unwrap();
        assert!(!wire.contains("SUPER_SECRET_PW") && !wire.contains("CHILD_SECRET") && !wire.contains("MY_PASSWORD"));
    }

    #[test]
    fn menubar_security_filter_excludes_apple_services_recent_and_private_paths() {
        let handles = HandleStore::new();
        let scope = test_scope();
        let win_h = handles.mint(
            &scope,
            HandleKind::Window,
            "42:100".into(),
            "w-1".into(),
            "Fixture".into(),
            None,
            "w-1".into(),
        );
        let bound = handles.resolve(&scope, HandleKind::Window, &win_h).unwrap();
        let payload = serde_json::json!({
            "snapshot_id": "sm1",
            "app": "Fixture",
            "tree": {
                "role": "menubar",
                "children": [
                    { "ref_id": "@sm1:e1", "role": "menuitem", "name": "Apple" },
                    { "ref_id": "@sm1:e2", "role": "menuitem", "name": "Services" },
                    { "ref_id": "@sm1:e3", "role": "menuitem", "name": "Open Recent" },
                    {
                        "role": "menuitem",
                        "name": "Fixture",
                        "children": [{ "role": "menu", "children": [
                            { "ref_id": "@sm1:e4", "role": "menuitem", "name": "Quota Demo", "available_actions": ["press"] },
                            { "ref_id": "@sm1:e5", "role": "menuitem", "name": "/Users/alice/secret.txt" }
                        ] }]
                    }
                ]
            }
        });
        let (root, _, _) = parse_snapshot_tree(
            &handles,
            &scope,
            Some(&bound),
            DesktopSurface::Menubar,
            &payload,
            &payload,
            DEFAULT_MAX_DEPTH,
            DEFAULT_MAX_NODES,
        )
        .unwrap();
        assert_eq!(root.children.len(), 1);
        assert_eq!(root.children[0].label, "Fixture");
        let items = &root.children[0].children[0].children;
        assert_eq!(items[0].label, "Quota Demo");
        assert!(HandleStore::looks_like_opaque_handle(&items[0].handle));
        assert_eq!(items[1].label, PROTECTED_PLACEHOLDER);
    }

    #[test]
    fn native_menu_excludes_localized_system_and_nested_recent_entries_before_minting() {
        let handles = HandleStore::new();
        let scope = test_scope();
        let token = handles.mint_window(&scope, "42:100".into(), "w-1".into(), "Fixture".into(), None);
        let bound = handles.resolve(&scope, HandleKind::Window, &token).unwrap();
        let payload = serde_json::json!({"snapshot_id":"s","app":"Fixture","tree":{
        "role":"menu","children":[
            {"role":"group","name":"Leading non-menu","children":[
                {"role":"menu","children":[{"role":"menuitem","name":"Leading secret","ref_id":"@s:e6"}]}]},
            {"role":"menuitem","name":"Sistem privat","ref_id":"@s:e1","children":[
                {"role":"menu","children":[{"role":"menuitem","name":"Localized system secret","ref_id":"@s:e7","available_actions":["Click"]}]}]},
            {"role":"group","name":"Ambiguous title","children":[
                {"role":"menu","children":[{"role":"menuitem","name":"Untrusted secret","ref_id":"@s:e8","available_actions":["Click"]}]}]},
            {"role":"menuitem","name":"Ambiguous parent","children":[
                {"role":"group","children":[{"role":"menuitem","name":"Nested secret","ref_id":"@s:e9","available_actions":["Click"]}]}]},
            {"role":"menuitem","name":"Two menus","children":[
                {"role":"menu","children":[{"role":"menuitem","name":"Wrong secret","ref_id":"@s:e10","available_actions":["Click"]}]},
                {"role":"menu","children":[]}]},
            {"role":"menuitem","name":"Unread children","children_count":2,"children":[
                {"role":"menu","children":[{"role":"menuitem","name":"Partial secret","ref_id":"@s:e11","available_actions":["Click"]}]}]},
            {"role":"menuitem","name":"Fixture","ref_id":"@s:e2","available_actions":["Click"],"children":[
                {"role":"menu","children":[
                    {"role":"menuitem","name":"Quota Demo","ref_id":"@s:e3","available_actions":["Click"]},
                    {"role":"menuitem","name":"Deschise recent","ref_id":"@s:e4","children":[
                        {"role":"menu","children":[{"name":"Private document","role":"menuitem","ref_id":"@s:e5"}]}]}
                ]}]}
        ]}});
        let parse = |data: &Value| {
            parse_snapshot_tree(&handles, &scope, Some(&bound), DesktopSurface::Menubar, data, data, 16, 250)
        };
        let (menu, truncated, _) = parse(&payload).unwrap();
        let wire = serde_json::to_string(&menu).unwrap();
        assert!(truncated && wire.contains("Quota Demo"));
        assert!(
            !wire.contains("Sistem privat") && !wire.contains("Deschise recent") && !wire.contains("Private document")
        );
        assert!(!wire.contains("Leading") && !wire.contains("secret"));
        assert!(menu.children.iter().all(|title| title.handle.is_empty()));
        let mut no_title = payload.clone();
        no_title["tree"]["children"] = serde_json::json!([{"role":"group"}]);
        assert!(parse(&no_title).is_err());
        assert_eq!(handles.len(), 2);
        let mut no_owner = payload.clone();
        no_owner.as_object_mut().unwrap().remove("app");
        assert!(parse(&no_owner).is_err());
        let mut hidden = payload;
        hidden["tree"]["hidden"] = true.into();
        assert!(parse(&hidden).is_err());
        assert_eq!(handles.len(), 2);
    }

    #[test]
    fn menubar_find_requires_proven_leaf_in_addition_to_press_and_safe_match() {
        let handles = HandleStore::new();
        let scope = test_scope();
        let token = handles.mint_window(&scope, "42:100".into(), "w-1".into(), "Fixture".into(), None);
        let bound = handles.resolve(&scope, HandleKind::Window, &token).unwrap();
        let hit = |name: &str, id: u8| {
            serde_json::json!({
                "role":"menuitem", "ref_id":format!("@sf:e{id}"), "name":name,
                "cf4_safe":true, "interactive":true, "available_actions":["press"]
            })
        };
        let title = hit("Fixture", 1);
        let mut opener = hit("Deschise recent", 2);
        opener["cf4_menu_leaf"] = false.into();
        let mut incomplete = hit("Unverified submenu", 3);
        incomplete["cf4_menu_leaf"] = true.into();
        incomplete["children_count"] = 1.into();
        let mut leaf = hit("Quota Demo", 4);
        leaf["cf4_menu_leaf"] = true.into();
        // The pinned LocatorMatchData has no action list. An interactive
        // leaf with a real ref still requires a fresh inspection to press.
        let display_only = serde_json::json!({
            "ref_id":"@sf:e5", "role":"menuitem", "name":"Information", "states":["enabled"],
            "interactive":true, "cf4_safe":true, "cf4_menu_leaf":true
        });
        let payload = serde_json::json!({
            "snapshot_id":"sf", "app":"Fixture", "matches":[title, opener, incomplete, leaf, display_only]
        });
        let (matches, _, _) =
            parse_find_matches(&handles, &scope, Some(&bound), DesktopSurface::Menubar, &payload, &payload, None)
                .unwrap();
        assert_eq!(matches.len(), 2);
        assert_eq!(matches[0].label, "Quota Demo");
        assert!(HandleStore::looks_like_opaque_handle(&matches[0].handle));
        assert_eq!(matches[1].label, "Information");
        assert!(matches[1].handle.is_empty() && matches[1].actions.is_empty());
        assert_eq!(handles.len(), 2);
    }

    #[test]
    fn find_matches_invalidates_prior_handles_even_on_empty_or_no_snapshot_and_omits_protected() {
        let handles = HandleStore::new();
        let scope = test_scope();
        let win_h =
            handles.mint(&scope, HandleKind::Window, "42:100".into(), "w-1".into(), "App".into(), None, "w-1".into());
        let bound = handles.resolve(&scope, HandleKind::Window, &win_h).unwrap();

        let old_snap = handles.begin_window_snapshot(&scope, "42:100", "w-1", "old-snap").unwrap();
        let old_el = handles.mint(
            &scope,
            HandleKind::Element,
            "42:100".into(),
            "w-1".into(),
            "App".into(),
            Some(old_snap),
            "@old-snap:e1".into(),
        );
        assert!(handles.resolve(&scope, HandleKind::Element, &old_el).is_ok());

        // Empty find with no snapshot_id MUST STILL invalidate `old_el`!
        let empty_payload = serde_json::json!({ "matches": [] });
        let (matches, truncated, _) = parse_find_matches(
            &handles,
            &scope,
            Some(&bound),
            DesktopSurface::Window,
            &empty_payload,
            &empty_payload,
            Some(10),
        )
        .unwrap();
        assert!(matches.is_empty());
        assert!(!truncated);
        assert_eq!(
            handles.resolve(&scope, HandleKind::Element, &old_el).unwrap_err().code,
            DesktopErrorCode::StaleTarget
        );

        // Protected match omitted without leaking raw count; non-interactive match keeps empty handle.
        let mixed = serde_json::json!({
            "snapshot_id": "sf2",
            "matches": [
                { "ref_id": "@sf2:e1", "role": "AXSecureTextField", "name": "Secret", "value": "TOP_SECRET", "interactive": true },
                { "ref_id": null, "cf4_safe": true, "role": "group", "name": "Header", "interactive": false },
                { "ref_id": "@sf2:e2", "cf4_safe": true, "role": "button", "name": "Usage Model Quota", "interactive": true, "available_actions": ["press"] }
            ]
        });
        let (matches, _, _) =
            parse_find_matches(&handles, &scope, Some(&bound), DesktopSurface::Window, &mixed, &mixed, Some(10))
                .unwrap();
        assert_eq!(matches.len(), 2);
        assert!(matches[0].handle.is_empty(), "non-interactive match keeps empty handle");
        assert_eq!(matches[1].label, "Usage Model Quota");
        assert!(HandleStore::looks_like_opaque_handle(&matches[1].handle));
        assert!(!serde_json::to_string(&matches).unwrap().contains("TOP_SECRET"));
    }
}
