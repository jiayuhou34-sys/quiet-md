//! `board-state <label>`: one log line of the open 画板's state for
//! tools/harness/board_keys.py (the tool, the viewport, the selection, the
//! line editor, the right-click menu), read back by the script.
use super::*;
use crate::app::Workspace;

pub(super) fn step(label: &str, ws: &mut Workspace, cx: &mut Context<Workspace>) {
    let Some(v) = ws.editor.as_ref().and_then(|e| e.read(cx).board_view()) else { eprintln!("devtools: board-state {label}: no board open"); std::process::exit(3) };
    let me = v.read(cx);
    let a = &me.app;
    let vp = me.viewport();
    let sel: Vec<String> = me.scene.non_deleted_elements().filter(|e| a.selected_element_ids.contains(&e.id)).map(|e| {
        let l = e.linear();
        format!("{:?}/{}/{:?}/{}", e.ty(), l.map_or(0, |l| l.points.len()), l.and_then(|l| l.end_arrowhead), e.is_line_polygon())
    }).collect();
    let pts = me.linear.as_ref().filter(|l| l.is_editing).map(|l| format!("{:?}", l.selected_points_indices.clone().unwrap_or_default())).unwrap_or("-".into());
    eprintln!("devtools: board-state {label} tool={:?} locked={} arrow={:?} zoom={:.3} scroll={:.1},{:.1} elements={} selected=[{}] editing={} menu={} variability={:?}",
        a.active_tool.ty, a.active_tool.locked, a.current_item_arrow_type, vp.zoom, vp.scroll_x, vp.scroll_y,
        me.scene.non_deleted_elements().count(), sel.join(" "), pts, me.menu.is_some(), a.current_item_stroke_variability);
}
