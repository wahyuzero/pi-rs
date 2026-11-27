use crate::component::Component;
use crate::scroll_view::{ScrollbarMode, ScrollView};
use crate::stack::{allocate_stack_sizes, StackAlign, StackEntryLike, VisibleSpec};
use crate::terminal_image::{crop_kitty_image_line, get_kitty_image_metadata, get_max_kitty_image_rows, is_image_line};
use crate::tui_core::{composite_tui_line, CURSOR_MARKER};
use crate::utils::{extract_ansi_code, get_active_background_ansi, get_grapheme_cell_range, js_loop_count, js_repeat_count, slice_by_column, visible_width};

// ======================================================================
// layout-node.ts — model node
// ======================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StackLayoutType {
    VStack,
    HStack,
}

pub struct LayoutStackEntry {
    pub component: LayoutComponent,
    pub basis: Option<f64>,
    pub grow: Option<f64>,
    pub shrink: Option<f64>,
    pub min_size: Option<f64>,
    pub max_size: Option<f64>,
    pub visible: VisibleSpec,
}

impl StackEntryLike for LayoutStackEntry {
    fn entry_component(&mut self) -> &mut dyn Component {
        &mut self.component
    }
    fn entry_basis(&self) -> Option<f64> {
        self.basis
    }
    fn entry_grow(&self) -> Option<f64> {
        self.grow
    }
    fn entry_shrink(&self) -> Option<f64> {
        self.shrink
    }
    fn entry_min_size(&self) -> Option<f64> {
        self.min_size
    }
    fn entry_max_size(&self) -> Option<f64> {
        self.max_size
    }
    fn entry_visible(&self, w: f64, h: f64) -> bool {
        self.visible.eval(w, h)
    }
}

/// `LayoutNode` (layout-node.ts) — StackLayoutNode | ScrollLayoutNode.
pub enum LayoutComponent {
    Leaf(Box<dyn Component>),
    Stack {
        layout_type: StackLayoutType,
        entries: Vec<LayoutStackEntry>,
        gap: f64,
        align: StackAlign,
    },
    Scroll(Box<ScrollView>),
}

impl Component for LayoutComponent {
    fn render(&mut self, width: f64) -> Result<Vec<String>, String> {
        match self {
            LayoutComponent::Leaf(component) => component.render(width),
            LayoutComponent::Stack { layout_type, entries, gap, align } => match layout_type {
                StackLayoutType::VStack => crate::v_stack::render_v_stack(entries, *gap, width),
                StackLayoutType::HStack => crate::h_stack::render_h_stack(entries, *gap, *align, width),
            },
            LayoutComponent::Scroll(scroll) => scroll.render_scroll(width),
        }
    }

    fn invalidate(&mut self) {
        match self {
            LayoutComponent::Leaf(component) => component.invalidate(),
            LayoutComponent::Stack { entries, .. } => {
                for entry in entries {
                    entry.component.invalidate();
                }
            }
            LayoutComponent::Scroll(scroll) => scroll.child.invalidate(),
        }
    }
}

// ======================================================================
// layout.ts
// ======================================================================

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct LayoutRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

pub struct LayoutBox {
    pub rect: LayoutRect,
    pub clip: LayoutRect,
    pub children: Vec<LayoutBox>,
    pub lines: Option<Vec<String>>,
    pub line_offset: f64,
    pub scroll: Option<ScrollViewPaintState>,
    pub scroll_content_lines: Option<Vec<String>>,
    pub layer: f64,
    pub source_path: Vec<usize>,
}

#[derive(Debug, Clone)]
pub struct PrimaryScrollViewPath {
    pub box_path: Vec<usize>,
    pub source_path: Vec<usize>,
}

#[derive(Debug, Clone, Copy)]
pub struct ScrollViewPaintState {
    pub scroll_top: f64,
    pub scrollbar: ScrollbarMode,
    pub is_scrollbar_visible: bool,
    pub is_scrollbar_active: bool,
}

fn intersect(a: LayoutRect, b: LayoutRect) -> LayoutRect {
    let x = a.x.max(b.x);
    let y = a.y.max(b.y);
    let right = (a.x + a.width).min(b.x + b.width);
    let bottom = (a.y + a.height).min(b.y + b.height);
    LayoutRect { x, y, width: (right - x).max(0.0), height: (bottom - y).max(0.0) }
}

fn measure_height(component: &mut LayoutComponent, width: f64) -> Result<usize, String> {
    Ok(component.render(width)?.len())
}

fn measure_width(component: &mut LayoutComponent, width: f64) -> Result<f64, String> {
    Ok(component
        .render(width)?
        .iter()
        .map(|line| visible_width(line) as f64)
        .fold(0.0f64, f64::max))
}

fn translate_box(box_: &mut LayoutBox, delta_y: f64) {
    box_.rect.y += delta_y;
    for child in &mut box_.children {
        translate_box(child, delta_y);
    }
}

fn update_clips(box_: &mut LayoutBox, parent_clip: LayoutRect) {
    box_.clip = intersect(parent_clip, box_.rect);
    let clip = box_.clip;
    for child in &mut box_.children {
        update_clips(child, clip);
    }
}

struct LayoutContext {
    viewport_width: f64,
    viewport_height: f64,
    primary_scroll_view: Option<serde_json::Value>,
    box_path: Vec<usize>,
    source_path: Vec<usize>,
    primary_path: Option<PrimaryScrollViewPath>,
}

fn layout_component(
    context: &mut LayoutContext,
    component: &mut LayoutComponent,
    x: f64,
    y: f64,
    width: f64,
    height: Option<f64>,
    clip: LayoutRect,
) -> Result<LayoutBox, String> {
    let safe_width = 1.0f64.max(width.floor());
    match component {
        LayoutComponent::Stack { layout_type, entries, gap, align } => {
            layout_stack(context, entries, *gap, *align, *layout_type, x, y, safe_width, height, clip)
        }
        LayoutComponent::Scroll(scroll) => layout_scroll(context, scroll, x, y, safe_width, height, clip),
        LayoutComponent::Leaf(component) => {
            let lines = component.render(safe_width)?;
            let allocated_height = match height {
                None => lines.len() as f64,
                Some(height) => 0.0f64.max(height.floor()),
            };
            let mut line_offset = 0.0;
            if lines.len() as f64 > allocated_height && allocated_height > 0.0 {
                let cursor_line = lines.iter().position(|line| line.contains(CURSOR_MARKER));
                if let Some(cursor_line) = cursor_line {
                    if cursor_line as f64 >= allocated_height {
                        line_offset = cursor_line as f64 - allocated_height + 1.0;
                    }
                }
            }
            let rect = LayoutRect { x, y, width: safe_width, height: allocated_height };
            Ok(LayoutBox {
                rect,
                clip: intersect(clip, rect),
                children: Vec::new(),
                lines: Some(lines),
                line_offset,
                scroll: None,
                scroll_content_lines: None,
                layer: 0.0,
                source_path: context.source_path.clone(),
            })
        }
    }
}

fn layout_stack(
    context: &mut LayoutContext,
    entries: &mut Vec<LayoutStackEntry>,
    gap: f64,
    align: StackAlign,
    layout_type: StackLayoutType,
    x: f64,
    y: f64,
    safe_width: f64,
    height: Option<f64>,
    clip: LayoutRect,
) -> Result<LayoutBox, String> {
    // visibleStackEntries(node.entries, context.viewport)
    let visible: Vec<usize> = entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.entry_visible(context.viewport_width, context.viewport_height))
        .map(|(index, _)| index)
        .collect();
    let gap_total = 0.0f64.max(visible.len() as f64 - 1.0) * gap;

    if layout_type == StackLayoutType::VStack {
        // intrinsicHeights
        let mut intrinsic_heights: Vec<f64> = Vec::new();
        for &index in &visible {
            let entry = &mut entries[index];
            intrinsic_heights.push(match entry.basis {
                Some(basis) => basis,
                None => measure_height(&mut entry.component, safe_width)? as f64,
            });
        }
        let entry_refs: Vec<&LayoutStackEntry> = visible.iter().map(|&i| &entries[i]).collect();
        let sizes = allocate_stack_sizes(&entry_refs, &intrinsic_heights, height, gap);
        let natural_height: f64 = sizes.iter().sum::<f64>() + gap_total;
        let allocated_height = match height {
            None => natural_height,
            Some(height) => 0.0f64.max(height.floor()),
        };
        let rect = LayoutRect { x, y, width: safe_width, height: allocated_height };
        let box_clip = intersect(clip, rect);
        let mut box_ = LayoutBox {
            rect,
            clip: box_clip,
            children: Vec::new(),
            lines: None,
            line_offset: 0.0,
            scroll: None,
            scroll_content_lines: None,
            layer: 0.0,
            source_path: context.source_path.clone(),
        };
        let mut child_y = y;
        for (position, &index) in visible.iter().enumerate() {
            let child_clip = box_.clip;
            context.box_path.push(position);
            context.source_path.push(index);
            let child = layout_component(
                context,
                &mut entries[index].component,
                x,
                child_y,
                safe_width,
                Some(sizes[position]),
                child_clip,
            );
            context.box_path.pop();
            context.source_path.pop();
            box_.children.push(child?);
            child_y += sizes[position] + gap;
        }
        return Ok(box_);
    }

    // HStack
    let mut intrinsic_widths: Vec<f64> = Vec::new();
    for &index in &visible {
        let entry = &mut entries[index];
        intrinsic_widths.push(match entry.basis {
            Some(basis) => basis,
            None => measure_width(&mut entry.component, safe_width)?,
        });
    }
    let entry_refs: Vec<&LayoutStackEntry> = visible.iter().map(|&i| &entries[i]).collect();
    let widths = allocate_stack_sizes(&entry_refs, &intrinsic_widths, Some(safe_width), gap);
    let mut intrinsic_heights: Vec<f64> = Vec::new();
    for (position, &index) in visible.iter().enumerate() {
        let entry = &mut entries[index];
        intrinsic_heights.push(measure_height(&mut entry.component, 1.0f64.max(widths[position]))? as f64);
    }
    let allocated_height = match height {
        None => intrinsic_heights.iter().copied().fold(0.0f64, f64::max),
        Some(height) => 0.0f64.max(height),
    };
    let rect = LayoutRect { x, y, width: safe_width, height: allocated_height };
    let box_clip = intersect(clip, rect);
    let mut box_ = LayoutBox {
        rect,
        clip: box_clip,
        children: Vec::new(),
        lines: None,
        line_offset: 0.0,
        scroll: None,
        scroll_content_lines: None,
        layer: 0.0,
        source_path: context.source_path.clone(),
    };
    let mut child_x = x;
    for (position, &index) in visible.iter().enumerate() {
        let natural_child_height = intrinsic_heights[position];
        let child_height = if align == StackAlign::Stretch {
            allocated_height
        } else {
            allocated_height.min(natural_child_height)
        };
        let mut child_y = y;
        if align == StackAlign::Center {
            child_y += ((allocated_height - child_height) / 2.0).floor();
        } else if align == StackAlign::End {
            child_y += allocated_height - child_height;
        }
        let child_width = widths[position];
        let child_clip = box_.clip;
        if child_width == 0.0 {
            box_.children.push(LayoutBox {
                rect: LayoutRect { x: child_x, y: child_y, width: 0.0, height: child_height },
                clip: LayoutRect { x: child_x, y: child_y, width: 0.0, height: 0.0 },
                children: Vec::new(),
                lines: None,
                line_offset: 0.0,
                scroll: None,
                scroll_content_lines: None,
                layer: 0.0,
                source_path: {
                    context.box_path.push(position);
                    context.source_path.push(index);
                    let path = context.source_path.clone();
                    context.box_path.pop();
                    context.source_path.pop();
                    path
                },
            });
        } else {
            context.box_path.push(position);
            context.source_path.push(index);
            let child = layout_component(
                context,
                &mut entries[index].component,
                child_x,
                child_y,
                child_width,
                Some(child_height),
                child_clip,
            );
            context.box_path.pop();
            context.source_path.pop();
            box_.children.push(child?);
        }
        child_x += child_width + gap;
    }
    Ok(box_)
}

fn layout_scroll(
    context: &mut LayoutContext,
    scroll: &mut ScrollView,
    x: f64,
    y: f64,
    safe_width: f64,
    height: Option<f64>,
    clip: LayoutRect,
) -> Result<LayoutBox, String> {
    let previous_scroll_top = scroll.scroll_top();
    let content_width = scroll.get_content_width(safe_width);
    context.box_path.push(0);
    context.source_path.push(0);
    let child_result = layout_component(
        context,
        &mut scroll.child,
        x,
        y - previous_scroll_top,
        content_width,
        None,
        clip,
    );
    context.box_path.pop();
    context.source_path.pop();
    let mut child_box = child_result?;
    let content_height = child_box.rect.height;
    let viewport_height = match height {
        None => content_height,
        Some(height) => 0.0f64.max(height.floor()),
    };
    scroll.update_layout(content_height, viewport_height);
    translate_box(&mut child_box, previous_scroll_top - scroll.scroll_top());
    if scroll.primary || context.primary_scroll_view.is_none() {
        context.primary_scroll_view = Some(serde_json::json!({
            "scrollTop": scroll.scroll_top(),
            "contentHeight": scroll.content_height_snapshot(),
            "viewportHeight": scroll.viewport_height(),
        }));
        context.primary_path = Some(PrimaryScrollViewPath {
            box_path: context.box_path.clone(),
            source_path: context.source_path.clone(),
        });
    }
    let rect = LayoutRect { x, y, width: safe_width, height: viewport_height };
    let child_clip = intersect(clip, rect);
    let scroll_content_lines = scroll.child.render(content_width)?;
    let mut box_ = LayoutBox {
        rect,
        clip: child_clip,
        children: Vec::new(),
        lines: None,
        line_offset: 0.0,
        scroll: Some(ScrollViewPaintState {
            scroll_top: scroll.scroll_top(),
            scrollbar: scroll.scrollbar,
            is_scrollbar_visible: scroll.is_scrollbar_visible(),
            is_scrollbar_active: scroll.is_scrollbar_active(),
        }),
        scroll_content_lines: Some(scroll_content_lines),
        layer: 0.0,
        source_path: context.source_path.clone(),
    };
    update_clips(&mut child_box, child_clip);
    box_.children.push(child_box);
    Ok(box_)
}

// ======================================================================
// scrollbar + paint
// ======================================================================

fn replace_scrollbar_cell(
    line: &str,
    column: f64,
    total_width: f64,
    replacement: &str,
    preserve_target_background: bool,
) -> String {
    if is_image_line(line) {
        return line.to_string();
    }

    let grapheme_range = get_grapheme_cell_range(line, column);
    let start = grapheme_range.map(|(s, _)| s as f64).unwrap_or(column);
    let end = grapheme_range.map(|(_, e)| e as f64).unwrap_or(column + 1.0);
    let before = slice_by_column(line, 0.0, start, true);
    let target = slice_by_column(line, start, end - start, true);
    let after = slice_by_column(line, end, 0.0f64.max(total_width - end), true);

    let mut target_prefix = String::new();
    let mut target_index = 0usize;
    while target_index < js_semantics::utf16_len(&target) {
        let Some(ansi) = extract_ansi_code(&target, target_index) else {
            break;
        };
        target_prefix.push_str(&ansi.code);
        target_index += ansi.length;
    }
    let before_padding = " ".repeat(js_repeat_count(0.0f64.max(start - visible_width(&before) as f64)));
    let cell_padding_before = " ".repeat(js_repeat_count(0.0f64.max(column - start)));
    let cell_padding_after = " ".repeat(js_repeat_count(0.0f64.max(end - column - 1.0)));
    let target_style = format!(
        "\x1b[0m\x1b]8;;\x07{}",
        if preserve_target_background { get_active_background_ansi(&target_prefix) } else { String::new() }
    );
    format!("{before}{before_padding}{target_style}{cell_padding_before}{replacement}{cell_padding_after}{after}")
}

#[derive(Debug, Clone, Copy)]
pub struct ScrollbarGeometry {
    pub column: f64,
    pub track_top: f64,
    pub track_height: f64,
    pub thumb_top: f64,
    pub thumb_height: f64,
    pub max_scroll_top: f64,
}

pub fn get_scrollbar_geometry(box_: &LayoutBox, include_hidden_auto: bool) -> Option<ScrollbarGeometry> {
    let scroll = box_.scroll.as_ref()?;
    if box_.rect.width <= 0.0 || box_.rect.height <= 0.0 {
        return None;
    }
    let content_height = box_
        .children
        .first()
        .map(|child| child.rect.height)
        .or_else(|| box_.scroll_content_lines.as_ref().map(|lines| lines.len() as f64))
        .unwrap_or(0.0);
    let track_height = box_.rect.height;
    let can_reveal_hidden_auto =
        include_hidden_auto && scroll.scrollbar == ScrollbarMode::Auto && content_height > track_height;
    if !scroll.is_scrollbar_visible && !can_reveal_hidden_auto {
        return None;
    }

    let min_thumb_height = 2.0f64.min(track_height);
    let thumb_height = min_thumb_height.max(
        track_height.min(((track_height * track_height) / content_height).round()),
    );
    let max_scroll_top = 0.0f64.max(content_height - track_height);
    let max_thumb_top = track_height - thumb_height;
    let thumb_offset = if max_scroll_top == 0.0 {
        0.0
    } else {
        ((scroll.scroll_top / max_scroll_top) * max_thumb_top).round()
    };
    let column = box_.rect.x + box_.rect.width - 1.0;
    if column < box_.clip.x || column >= box_.clip.x + box_.clip.width {
        return None;
    }

    Some(ScrollbarGeometry {
        column,
        track_top: box_.rect.y,
        track_height,
        thumb_top: box_.rect.y + thumb_offset,
        thumb_height,
        max_scroll_top,
    })
}

fn scrollbar_replacement(is_thumb: bool, is_active: bool) -> String {
    if is_thumb {
        let text = if is_active { "█" } else { "┃" };
        format!("\x1b[37m{text}\x1b[39m")
    } else {
        format!("\x1b[90m│\x1b[39m")
    }
}

fn paint_scrollbar(box_: &mut LayoutBox, screen: &mut [String], total_width: f64) {
    let Some(geometry) = get_scrollbar_geometry(box_, false) else {
        return;
    };
    let Some(scroll) = box_.scroll else {
        return;
    };
    for offset in 0..js_loop_count(geometry.track_height) {
        let row = geometry.track_top + offset as f64;
        if row < box_.clip.y || row >= box_.clip.y + box_.clip.height || row < 0.0 || row >= screen.len() as f64 {
            continue;
        }
        let is_thumb = row >= geometry.thumb_top && row < geometry.thumb_top + geometry.thumb_height;
        let replacement = scrollbar_replacement(is_thumb, scroll.is_scrollbar_active);
        let row_index = row as usize;
        screen[row_index] = replace_scrollbar_cell(
            screen[row_index].as_str(),
            geometry.column,
            total_width,
            &replacement,
            scroll.scrollbar != ScrollbarMode::Always,
        );
    }
}

fn strip_osc133_zone_prefix(line: &str) -> String {
    let units = js_semantics::utf16_units(line);
    let mut pos = 0usize;
    loop {
        let rest = &units[pos..];
        // \x1b ] 1 3 3 ; [ABC] (\x07 | \x1b \\)
        if rest.len() < 8 || rest[0] != 0x1b || rest[1] != b']' as u16 {
            break;
        }
        if rest[2] != b'1' as u16 || rest[3] != b'3' as u16 || rest[4] != b'3' as u16 || rest[5] != b';' as u16 {
            break;
        }
        let zone = rest[6];
        if zone != b'A' as u16 && zone != b'B' as u16 && zone != b'C' as u16 {
            break;
        }
        if rest[7] == 0x07 {
            pos += 8;
        } else if rest[7] == 0x1b && rest.get(8) == Some(&(b'\\' as u16)) {
            pos += 9;
        } else {
            break;
        }
    }
    if pos == 0 {
        line.to_string()
    } else {
        js_semantics::utf16_to_string(&units[pos..])
    }
}

fn paint_box(box_: &mut LayoutBox, screen: &mut [String], total_width: f64) {
    if let Some(lines) = &box_.lines {
        let offset = box_.line_offset;
        let first_row = box_.rect.y.max(box_.clip.y).max(0.0);
        let last_row = (box_.rect.y + box_.rect.height)
            .min(box_.clip.y + box_.clip.height)
            .min(screen.len() as f64);
        for row in first_row as usize..last_row as usize {
            let row_f = row as f64;
            let source_index = (offset + row_f - box_.rect.y) as usize;
            let Some(source_line) = lines.get(source_index) else {
                continue;
            };
            let mut line = strip_osc133_zone_prefix(source_line);
            const IMAGE_METADATA_PLACEHOLDER: &str = "";
            let _ = IMAGE_METADATA_PLACEHOLDER;
            if let Some(image_metadata) = kitty_metadata_rows(&line) {
                let clip_bottom = (screen.len() as f64).min(box_.clip.y + box_.clip.height);
                let visible_rows = image_metadata.min(clip_bottom - row_f);
                if visible_rows < image_metadata {
                    line = crop_kitty_image_line(&line, 0.0, visible_rows);
                }
            }
            if box_.rect.x == 0.0 && box_.rect.width >= total_width && (is_image_line(&line) || screen[row].is_empty()) {
                screen[row] = line;
            } else {
                screen[row] = composite_tui_line(&screen[row].clone(), &line, box_.rect.x, box_.rect.width, total_width);
            }
        }
    }
    for child in &mut box_.children {
        paint_box(child, screen, total_width);
    }

    if let (Some(scroll), Some(scroll_content_lines)) = (&box_.scroll, &box_.scroll_content_lines) {
        if scroll.scroll_top > 0.0 && box_.rect.height > 0.0 {
            let scroll_top = scroll.scroll_top;
            let min_row = 0.0f64.max(scroll_top - get_max_kitty_image_rows());
            let mut image_row = scroll_top - 1.0;
            while image_row >= min_row {
                let image_line = scroll_content_lines.get(image_row as usize).map(String::as_str).unwrap_or("");
                if is_image_line(image_line) {
                    if let Some(metadata) = get_kitty_image_metadata(image_line) {
                        let hidden_rows = scroll_top - image_row;
                        if hidden_rows < metadata.rows {
                            let visible_rows = box_.rect.height.min(metadata.rows - hidden_rows);
                            let cropped = crop_kitty_image_line(image_line, hidden_rows, visible_rows);
                            if box_.rect.x == 0.0 && box_.rect.width >= total_width {
                                let target = box_.rect.y as usize;
                                if target < screen.len() {
                                    screen[target] = cropped;
                                }
                            }
                        }
                    }
                    break;
                }
                image_row -= 1.0;
            }
        }
    }

    paint_scrollbar(box_, screen, total_width);
}

fn kitty_metadata_rows(line: &str) -> Option<f64> {
    get_kitty_image_metadata(line).map(|m| m.rows)
}

pub struct LayoutFrame {
    pub lines: Vec<String>,
    pub primary_scroll_view: Option<serde_json::Value>,
    pub primary_scroll_view_path: Option<PrimaryScrollViewPath>,
    pub root: LayoutBox,
    pub width: f64,
    pub height: f64,
}

pub fn render_layout_frame(root: &mut LayoutComponent, width: f64, height: f64) -> Result<LayoutFrame, String> {
    let safe_width = 1.0f64.max(width.floor());
    let safe_height = 1.0f64.max(height.floor());
    let mut context = LayoutContext {
        viewport_width: safe_width,
        viewport_height: safe_height,
        primary_scroll_view: None,
        box_path: Vec::new(),
        source_path: Vec::new(),
        primary_path: None,
    };
    let mut root_box = layout_component(
        &mut context,
        root,
        0.0,
        0.0,
        safe_width,
        Some(safe_height),
        LayoutRect { x: 0.0, y: 0.0, width: safe_width, height: safe_height },
    )?;
    let mut lines: Vec<String> = vec![String::new(); safe_height as usize];
    paint_box(&mut root_box, &mut lines, safe_width);
    Ok(LayoutFrame {
        lines,
        primary_scroll_view: context.primary_scroll_view,
        primary_scroll_view_path: context.primary_path,
        root: root_box,
        width: safe_width,
        height: safe_height,
    })
}

pub fn box_at<'a>(root: &'a LayoutBox, path: &[usize]) -> Option<&'a LayoutBox> {
    let mut current = root;
    for &step in path {
        current = current.children.get(step)?;
    }
    Some(current)
}

pub fn scroll_source_at<'a>(root: &'a mut LayoutComponent, path: &[usize]) -> Option<&'a mut ScrollView> {
    let mut current = root;
    for &step in path {
        current = match current {
            LayoutComponent::Stack { entries, .. } => &mut entries.get_mut(step)?.component,
            LayoutComponent::Scroll(scroll) => &mut scroll.child,
            LayoutComponent::Leaf(_) => return None,
        };
        let _ = step;
    }
    match current {
        LayoutComponent::Scroll(scroll) => Some(scroll),
        _ => None,
    }
}

pub fn get_scroll_view_paths_at(frame: &LayoutFrame, x: f64, y: f64) -> Vec<(Vec<usize>, Vec<usize>)> {
    let mut result: Vec<(Vec<usize>, Vec<usize>, f64)> = Vec::new();
    let mut box_path = Vec::new();
    visit_scroll_view_paths_at(&frame.root, x, y, 0.0, &mut box_path, &mut result);
    result.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
    result.into_iter().map(|(source, box_, _)| (source, box_)).collect()
}

fn visit_scroll_view_paths_at(
    box_: &LayoutBox,
    x: f64,
    y: f64,
    depth: f64,
    box_path: &mut Vec<usize>,
    result: &mut Vec<(Vec<usize>, Vec<usize>, f64)>,
) {
    if !contains_point(box_.clip, x, y) {
        return;
    }
    if box_.scroll.is_some() && contains_point(box_.rect, x, y) {
        result.push((box_.source_path.clone(), box_path.clone(), depth));
    }
    for (index, child) in box_.children.iter().enumerate() {
        box_path.push(index);
        visit_scroll_view_paths_at(child, x, y, depth + 1.0, box_path, result);
        box_path.pop();
    }
}

// ======================================================================
// hit-test
// ======================================================================

fn contains_point(rect: LayoutRect, x: f64, y: f64) -> bool {
    x >= rect.x && x < rect.x + rect.width && y >= rect.y && y < rect.y + rect.height
}

fn visit_boxes_at(box_: &LayoutBox, x: f64, y: f64, depth: f64, path: &mut Vec<usize>, result: &mut Vec<(Vec<usize>, f64, f64)>) {
    if !contains_point(box_.clip, x, y) {
        return;
    }
    result.push((path.clone(), depth, box_.layer));
    for (index, child) in box_.children.iter().enumerate() {
        path.push(index);
        visit_boxes_at(child, x, y, depth + 1.0, path, result);
        path.pop();
    }
}

pub fn get_layout_boxes_at(frame: &LayoutFrame, x: f64, y: f64) -> Vec<Vec<usize>> {
    let mut result: Vec<(Vec<usize>, f64, f64)> = Vec::new();
    let mut path = Vec::new();
    visit_boxes_at(&frame.root, x, y, 0.0, &mut path, &mut result);
    result.sort_by(|a, b| {
        let layer = b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal);
        layer.then(b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal))
    });
    result.into_iter().map(|(path, _, _)| path).collect()
}

fn visit_scroll_views_at(box_: &LayoutBox, x: f64, y: f64, depth: f64, path: &mut Vec<usize>, result: &mut Vec<(Vec<usize>, f64)>) {
    if !contains_point(box_.clip, x, y) {
        return;
    }
    if box_.scroll.is_some() && contains_point(box_.rect, x, y) {
        result.push((path.clone(), depth));
    }
    for (index, child) in box_.children.iter().enumerate() {
        path.push(index);
        visit_scroll_views_at(child, x, y, depth + 1.0, path, result);
        path.pop();
    }
}

pub fn get_scroll_views_at(frame: &LayoutFrame, x: f64, y: f64) -> Vec<Vec<usize>> {
    let mut result: Vec<(Vec<usize>, f64)> = Vec::new();
    let mut path = Vec::new();
    visit_scroll_views_at(&frame.root, x, y, 0.0, &mut path, &mut result);
    result.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    result.into_iter().map(|(path, _)| path).collect()
}
