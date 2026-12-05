//! Composable layers: every editor window owns a Photoshop-style stack where exactly one
//! layer is the main canvas and every other lit layer becomes a reference group.
//!
//! The invariants enforced here are what the rest of the app relies on:
//! * a window with layers always has **exactly one** primary layer, and it is visible;
//! * the last visible layer can never be switched off;
//! * deleting a layer migrates its tabs instead of closing them;
//! * a window with no layers behaves exactly like an unlayered v2.4.0 window.

use crate::{
    files::Result,
    windows::session::{WindowLayer, WindowSession},
};
use rusqlite::Connection;
use std::collections::HashSet;

/// The six semantic paper-and-ink colours shared by layers and margin notes.
pub const COLORS: [&str; 6] = ["vermilion", "cobalt", "sage", "amber", "plum", "slate"];
/// The layer a window gets the first time the user asks for layers.
pub const DEFAULT_LAYER_NAME: &str = "正文";
const NAME_LIMIT: usize = 64;

pub fn valid_color(color: &str) -> Result<()> {
    if COLORS.contains(&color) {
        Ok(())
    } else {
        Err(format!("Unsupported layer colour: {color}").into())
    }
}

fn clean_name(name: &str) -> Result<String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("图层名称不能为空 / A layer needs a name".into());
    }
    if trimmed.chars().count() > NAME_LIMIT {
        return Err(format!(
            "图层名称最长 {NAME_LIMIT} 个字符 / Layer names are limited to {NAME_LIMIT} characters"
        )
        .into());
    }
    Ok(trimmed.to_owned())
}

/// A short, collision-resistant, URL-safe id. Layers never leave the local SQLite file, so
/// this only has to be unique inside one library.
fn new_id() -> Result<String> {
    let mut bytes = [0u8; 9];
    getrandom::fill(&mut bytes).map_err(|error| error.to_string())?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn position_of(layout: &WindowSession, layer_id: &str) -> Result<usize> {
    layout
        .layers
        .iter()
        .position(|layer| layer.id == layer_id)
        .ok_or_else(|| format!("Unknown layer: {layer_id}").into())
}

fn layer_mut<'a>(layout: &'a mut WindowSession, layer_id: &str) -> Result<&'a mut WindowLayer> {
    let position = position_of(layout, layer_id)?;
    Ok(&mut layout.layers[position])
}

/// Restore "exactly one primary layer, and it is visible". Returns false when no layer is
/// visible at all, which callers turn into an error before any state is persisted.
fn normalize(layout: &mut WindowSession) -> bool {
    let primary = layout.layers.iter().position(|layer| layer.is_primary);
    let primary_ok = primary.is_some_and(|at| layout.layers[at].visible);
    if !primary_ok {
        let next = layout.layers.iter().position(|layer| layer.visible);
        let Some(next) = next else { return false };
        for (at, layer) in layout.layers.iter_mut().enumerate() {
            layer.is_primary = at == next;
        }
    }
    for layer in &mut layout.layers {
        if layer.is_primary {
            layer.visible = true;
        }
    }
    // A tab can only name a layer that still exists.
    let owned: HashSet<String> = layout.layers.iter().map(|layer| layer.id.clone()).collect();
    for tab in &mut layout.tabs {
        if tab.layer_id.as_ref().is_some_and(|id| !owned.contains(id)) {
            tab.layer_id = None;
        }
    }
    layout.remember_active_doc();
    true
}

fn tabs_in(layout: &WindowSession, layer_id: &str) -> Vec<i64> {
    layout
        .tabs
        .iter()
        .filter(|tab| tab.layer_id.as_deref() == Some(layer_id))
        .map(|tab| tab.doc_id)
        .collect()
}

/// Create the default "正文" layer and pull every unlayered tab into it. Called the first
/// time a window asks for a layer, so the stack never starts half-assigned.
fn ensure_default_layer(layout: &mut WindowSession) -> Result<String> {
    if !layout.layers.is_empty() {
        return Ok(layout
            .layers
            .iter()
            .find(|layer| layer.is_primary)
            .map(|layer| layer.id.clone())
            .unwrap_or_default());
    }
    let id = new_id()?;
    layout.layers.push(WindowLayer {
        id: id.clone(),
        name: DEFAULT_LAYER_NAME.to_owned(),
        color: "vermilion".to_owned(),
        visible: true,
        is_primary: true,
        active_doc: layout.active_doc,
    });
    for tab in &mut layout.tabs {
        if tab.layer_id.is_none() {
            tab.layer_id = Some(id.clone());
        }
    }
    layout.remember_active_doc();
    Ok(id)
}

/// `create_layer`: add a layer on top of the stack. The first layer request on a window
/// first materialises the default layer, so no tab is ever left unassigned.
pub fn create(
    layout: &mut WindowSession,
    name: &str,
    color: Option<&str>,
    move_doc_id: Option<i64>,
) -> Result<String> {
    let name = clean_name(name)?;
    let color = color.unwrap_or(COLORS[0]);
    valid_color(color)?;
    ensure_default_layer(layout)?;
    let id = new_id()?;
    layout.layers.push(WindowLayer {
        id: id.clone(),
        name,
        color: color.to_owned(),
        visible: true,
        is_primary: false,
        active_doc: None,
    });
    if let Some(doc_id) = move_doc_id {
        let position = layout.tab_position(doc_id)?;
        layout.tabs[position].layer_id = Some(id.clone());
        let last = layout.layers.len() - 1;
        layout.layers[last].active_doc = Some(doc_id);
    }
    normalize(layout);
    Ok(id)
}

/// `update_layer`: rename, recolour, toggle the eye, or promote a layer to the main canvas.
pub fn update(
    layout: &mut WindowSession,
    layer_id: &str,
    name: Option<&str>,
    color: Option<&str>,
    visible: Option<bool>,
    is_primary: Option<bool>,
) -> Result<()> {
    position_of(layout, layer_id)?;
    if let Some(name) = name {
        let name = clean_name(name)?;
        layer_mut(layout, layer_id)?.name = name;
    }
    if let Some(color) = color {
        valid_color(color)?;
        layer_mut(layout, layer_id)?.color = color.to_owned();
    }
    if let Some(value) = visible {
        if !value && layout.layers.iter().filter(|layer| layer.visible).count() <= 1 {
            return Err(
                "最后一个可见图层不能关闭 / The last visible layer cannot be hidden".into(),
            );
        }
        layer_mut(layout, layer_id)?.visible = value;
    }
    if is_primary == Some(true) {
        for layer in &mut layout.layers {
            layer.is_primary = layer.id == layer_id;
            if layer.is_primary {
                layer.visible = true;
            }
        }
        let remembered = layer_mut(layout, layer_id)?.active_doc;
        let first = tabs_in(layout, layer_id).first().copied();
        let target = remembered.or(first);
        if let Some(doc_id) = target {
            layout.active_doc = Some(doc_id);
        }
        if let Some(doc_id) = target {
            layer_mut(layout, layer_id)?.active_doc = Some(doc_id);
        }
    }
    if !normalize(layout) {
        return Err("至少需要保留一个可见图层 / At least one layer must stay visible".into());
    }
    Ok(())
}

/// `focus_only_layer`: the PS "solo" gesture — this layer alone stays lit and becomes the
/// main canvas, every other layer folds away.
pub fn focus_only(layout: &mut WindowSession, layer_id: &str) -> Result<()> {
    position_of(layout, layer_id)?;
    for layer in &mut layout.layers {
        let selected = layer.id == layer_id;
        layer.visible = selected;
        layer.is_primary = selected;
    }
    let remembered = layer_mut(layout, layer_id)?.active_doc;
    let target = remembered.or_else(|| tabs_in(layout, layer_id).first().copied());
    if let Some(doc_id) = target {
        layout.active_doc = Some(doc_id);
        layer_mut(layout, layer_id)?.active_doc = Some(doc_id);
    }
    normalize(layout);
    Ok(())
}

/// `delete_layer`: never closes a tab. Its documents move to the remaining primary layer,
/// and removing the very last layer safely returns the window to the unlayered state.
pub fn delete(db: &Connection, layout: &mut WindowSession, layer_id: &str) -> Result<bool> {
    let position = position_of(layout, layer_id)?;
    if layout.layers.len() == 1 {
        for tab in &mut layout.tabs {
            tab.layer_id = None;
        }
        layout.layers.clear();
        crate::windows::session::erase_layer(db, &layout.id, layer_id)?;
        return Ok(true);
    }
    // Remember the documents before the layer disappears, so they can be handed over.
    let orphaned = tabs_in(layout, layer_id);
    layout.layers.remove(position);
    if !normalize(layout) {
        return Err("至少需要保留一个可见图层 / At least one layer must stay visible".into());
    }
    let primary = layout
        .layers
        .iter()
        .find(|layer| layer.is_primary)
        .map(|layer| layer.id.clone())
        .ok_or("Deleting a layer would leave no main canvas")?;
    for tab in &mut layout.tabs {
        if orphaned.contains(&tab.doc_id) {
            tab.layer_id = Some(primary.clone());
        }
    }
    normalize(layout);
    crate::windows::session::erase_layer(db, &layout.id, layer_id)?;
    Ok(false)
}

/// `assign_tab_layer`: move one open document to a layer, or back to the unlayered pool.
pub fn assign_tab(layout: &mut WindowSession, doc_id: i64, layer_id: Option<&str>) -> Result<()> {
    let position = layout.tab_position(doc_id)?;
    if let Some(layer_id) = layer_id {
        position_of(layout, layer_id)?;
    }
    layout.tabs[position].layer_id = layer_id.map(str::to_owned);
    normalize(layout);
    Ok(())
}

/// `reorder_layers`: the stack order the panel shows, top of the list first.
pub fn reorder(layout: &mut WindowSession, layer_ids: &[String]) -> Result<()> {
    let known: HashSet<&str> = layout
        .layers
        .iter()
        .map(|layer| layer.id.as_str())
        .collect();
    if layer_ids.len() != known.len()
        || layer_ids.iter().any(|id| !known.contains(id.as_str()))
        || layer_ids.iter().collect::<HashSet<_>>().len() != layer_ids.len()
    {
        return Err(
            "图层排序必须恰好包含全部图层 / Reordering must list every layer exactly once".into(),
        );
    }
    let mut ordered: Vec<WindowLayer> = Vec::with_capacity(layout.layers.len());
    for id in layer_ids {
        let position = position_of(layout, id)?;
        ordered.push(layout.layers[position].clone());
    }
    layout.layers = ordered;
    normalize(layout);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        storage::{self, Library, Session},
        windows::session::{self, WindowKind, WindowTab},
    };

    /// A real library with `tabs` scratch documents open in one editor window.
    fn window(db: &Connection, tabs: usize) -> Result<WindowSession> {
        let mut layout = WindowSession::new("editor-1".into(), WindowKind::Editor);
        for _ in 0..tabs {
            let doc_id = storage::insert_scratch(db)?;
            layout.insert_tab(
                WindowTab {
                    doc_id,
                    read_only: false,
                    layer_id: None,
                },
                layout.tabs.len(),
            );
        }
        Ok(layout)
    }

    #[test]
    fn first_layer_adopts_every_unlayered_tab() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let library = Library::open(dir.path(), dir.path(), false)?;
        library.access(|Session { db, .. }| {
            let mut layout = window(db, 3)?;
            let created = create(&mut layout, "设定", Some("cobalt"), None)?;
            assert_eq!(layout.layers.len(), 2);
            assert_eq!(layout.layers[0].name, DEFAULT_LAYER_NAME);
            assert!(layout.layers[0].is_primary && layout.layers[0].visible);
            assert!(!layout.layers[1].is_primary);
            assert_eq!(layout.layers[1].id, created);
            // Every tab now belongs to the default layer, and nothing was closed.
            assert_eq!(layout.tabs.len(), 3);
            assert!(layout
                .tabs
                .iter()
                .all(|tab| tab.layer_id.as_deref() == Some(layout.layers[0].id.as_str())));
            assert_eq!(layout.layers[0].active_doc, layout.active_doc);
            Ok(())
        })
    }

    #[test]
    fn switching_the_main_canvas_moves_the_active_document() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let library = Library::open(dir.path(), dir.path(), false)?;
        library.access(|Session { db, .. }| {
            let mut layout = window(db, 2)?;
            let moved = layout.tabs[0].doc_id;
            let body = create(&mut layout, "设定", Some("cobalt"), Some(moved))?;
            // Moving a document into the new layer must not silently steal the main canvas.
            assert_ne!(layout.active_doc, Some(moved));
            update(&mut layout, &body, None, None, None, Some(true))?;
            assert!(layout.layers[1].is_primary);
            assert_eq!(layout.active_doc, Some(moved));
            // Hiding the previous main canvas promotes the remaining layer automatically.
            let primary = layout.layers[0].id.clone();
            update(&mut layout, &primary, None, None, Some(false), None)?;
            assert!(!layout.layers[0].visible);
            assert!(layout.layers[1].is_primary);
            assert_eq!(
                layout
                    .layers
                    .iter()
                    .filter(|layer| layer.is_primary)
                    .count(),
                1
            );
            Ok(())
        })
    }

    #[test]
    fn solo_layer_hides_every_other_layer() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let library = Library::open(dir.path(), dir.path(), false)?;
        library.access(|Session { db, .. }| {
            let mut layout = window(db, 2)?;
            let moved = layout.tabs[0].doc_id;
            let second = create(&mut layout, "设定", None, Some(moved))?;
            let third = create(&mut layout, "考据", Some("plum"), None)?;
            focus_only(&mut layout, &third)?;
            assert_eq!(
                layout.layers.iter().filter(|layer| layer.visible).count(),
                1
            );
            assert!(layout
                .layers
                .iter()
                .all(|layer| layer.visible == (layer.id == third)));
            assert_eq!(
                layout
                    .layers
                    .iter()
                    .filter(|layer| layer.is_primary)
                    .count(),
                1
            );
            // Coming back restores the other eye without changing the main canvas.
            update(&mut layout, &second, None, None, Some(true), None)?;
            assert_eq!(
                layout.layers.iter().filter(|layer| layer.visible).count(),
                2
            );
            Ok(())
        })
    }

    #[test]
    fn the_last_visible_layer_can_never_be_switched_off() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let library = Library::open(dir.path(), dir.path(), false)?;
        library.access(|Session { db, .. }| {
            let mut layout = window(db, 1)?;
            let second = create(&mut layout, "设定", None, None)?;
            let only = layout.layers[0].id.clone();
            update(&mut layout, &second, None, None, Some(false), None)?;
            assert!(update(&mut layout, &only, None, None, Some(false), None).is_err());
            assert!(layout.layers[0].visible);
            assert!(layout.layers[0].is_primary);
            Ok(())
        })
    }

    #[test]
    fn deleting_a_layer_never_closes_a_document() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let library = Library::open(dir.path(), dir.path(), false)?;
        library.access(|Session { db, .. }| {
            let mut layout = window(db, 3)?;
            let moved = layout.tabs[1].doc_id;
            let body = create(&mut layout, "设定", Some("sage"), Some(moved))?;
            session::save(db, &layout)?;
            assert!(!delete(db, &mut layout, &body)?);
            assert_eq!(layout.tabs.len(), 3);
            assert_eq!(layout.layers.len(), 1);
            assert!(layout
                .tabs
                .iter()
                .all(|tab| tab.layer_id.as_deref() == Some(layout.layers[0].id.as_str())));
            session::save(db, &layout)?;
            // Removing the last layer returns the window to the unlayered v2.4.0 shape.
            let last = layout.layers[0].id.clone();
            assert!(delete(db, &mut layout, &last)?);
            assert!(layout.layers.is_empty());
            assert!(layout.tabs.iter().all(|tab| tab.layer_id.is_none()));
            session::save(db, &layout)?;
            let reloaded = session::require(db, "editor-1")?;
            assert!(reloaded.layers.is_empty());
            assert_eq!(reloaded.tabs.len(), 3);
            Ok(())
        })
    }

    #[test]
    fn rejects_unknown_colours_names_and_reorders() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let library = Library::open(dir.path(), dir.path(), false)?;
        library.access(|Session { db, .. }| {
            let mut layout = window(db, 1)?;
            assert!(create(&mut layout, "设定", Some("magenta"), None).is_err());
            assert!(create(&mut layout, "   ", None, None).is_err());
            assert!(create(&mut layout, &"名".repeat(NAME_LIMIT + 1), None, None).is_err());
            let first = create(&mut layout, "设定", None, None)?;
            let missing = layout.tabs[0].doc_id + 1000;
            assert!(assign_tab(&mut layout, missing, Some(&first)).is_err());
            assert!(reorder(&mut layout, &[first.clone()]).is_err());
            assert!(reorder(&mut layout, &[first.clone(), "nope".to_owned()]).is_err());
            let default = layout.layers[0].id.clone();
            reorder(&mut layout, &[first, default.clone()])?;
            assert_eq!(layout.layers[1].id, default);
            Ok(())
        })
    }
}
