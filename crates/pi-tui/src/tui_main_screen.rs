use crate::terminal_image::{self, is_image_line};
use crate::tui::{js_number_str, TuiBase, TuiStopOptions, TuiTerminal};
use crate::utils::{js_repeat_count, visible_width};

const KITTY_SEQUENCE_PREFIX: &str = "\x1b_G";
const MAX_RENDER_WRITE_CHARS: f64 = 1024.0 * 1024.0;

const CRASH_LOG_FILE: &str = "pi-tui-crash.log";

// ======================================================================
// BoundedTerminalWriter
// ======================================================================

struct BoundedTerminalWriter {
    buffer: Vec<u16>,
    written_chars: f64,
}

impl BoundedTerminalWriter {
    fn new() -> Self {
        BoundedTerminalWriter { buffer: Vec::new(), written_chars: 0.0 }
    }

    fn append(&mut self, value: &str, sink: &mut Vec<String>) {
        let units: Vec<u16> = value.encode_utf16().collect();
        let len = units.len();
        let mut offset = 0usize;
        while offset < len {
            let capacity = (MAX_RENDER_WRITE_CHARS - self.buffer.len() as f64) as usize;
            if capacity == 0 {
                self.flush(sink);
                continue;
            }
            let mut end = len.min(offset + capacity);
            if end < len {
                let last = units[end - 1];
                let next = units[end];
                if (0xd800..=0xdbff).contains(&last) && (0xdc00..=0xdfff).contains(&next) {
                    end -= 1;
                }
            }
            if end == offset {
                self.flush(sink);
                continue;
            }
            self.buffer.extend_from_slice(&units[offset..end]);
            offset = end;
            if self.buffer.len() as f64 == MAX_RENDER_WRITE_CHARS {
                self.flush(sink);
            }
        }
    }

    fn flush(&mut self, sink: &mut Vec<String>) {
        if self.buffer.is_empty() {
            return;
        }
        let text = String::from_utf16_lossy(&self.buffer);
        sink.push(text);
        self.written_chars += self.buffer.len() as f64;
        self.buffer.clear();
    }

    #[allow(dead_code)]
    fn length(&self) -> f64 {
        self.written_chars + self.buffer.len() as f64
    }
}

// ======================================================================
// Kitty image header parse
// ======================================================================

struct KittyImageHeader {
    ids: Vec<f64>,
    rows: f64,
}

fn parse_kitty_image_header(line: &str) -> Option<KittyImageHeader> {
    let sequence_start = line.find(KITTY_SEQUENCE_PREFIX)?;
    let params_start = sequence_start + KITTY_SEQUENCE_PREFIX.len();
    let params_end = line[params_start..].find(';')? + params_start;

    let mut ids: Vec<f64> = Vec::new();
    let mut rows = 1.0;
    for param in line[params_start..params_end].split(',') {
        // param.split("=", 2) — limit 2 JS: "a=b=c" → ["a", "b"].
        let (key, value) = match param.split_once('=') {
            Some((k, rest)) => match rest.split_once('=') {
                Some((v, _more)) => (k, Some(v)),
                None => (k, Some(rest)),
            },
            None => (param, None),
        };
        let Some(value) = value else { continue };
        let number_value = js_semantics::js_string_to_number(value);
        if !number_value.is_finite()
            || number_value.fract() != 0.0
            || number_value <= 0.0
            || number_value > 4294967295.0
        {
            continue;
        }
        if key == "i" {
            ids.push(number_value);
        } else if key == "r" {
            rows = number_value;
        }
    }
    Some(KittyImageHeader { ids, rows })
}

fn extract_kitty_image_ids(line: &str) -> Vec<f64> {
    parse_kitty_image_header(line).map(|h| h.ids).unwrap_or_default()
}

fn extract_kitty_image_rows(line: &str) -> f64 {
    parse_kitty_image_header(line).map(|h| h.rows).unwrap_or(1.0)
}

fn delete_kitty_images(ids: &[f64]) -> String {
    let mut buffer = String::new();
    for id in ids {
        buffer.push_str(&terminal_image::delete_kitty_image(*id));
    }
    buffer
}

fn collect_kitty_image_ids(lines: &[String]) -> Vec<f64> {
    let mut ids: Vec<f64> = Vec::new();
    for line in lines {
        for id in extract_kitty_image_ids(line) {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    ids
}

// ======================================================================
// doRender (TuiMainScreen)
// ======================================================================

pub fn main_screen_do_render<T: TuiTerminal>(tui: &mut TuiBase<T>) -> Result<(), String> {
    if tui.stopped {
        return Ok(());
    }
    let width = tui.terminal.tui_columns();
    let height = tui.terminal.tui_rows();
    let width_changed = tui.previous_width() != 0.0 && tui.previous_width() != width;
    let height_changed = tui.previous_height() != 0.0 && tui.previous_height() != height;
    let previous_buffer_length = if tui.previous_height() > 0.0 {
        tui.previous_viewport_top() + tui.previous_height()
    } else {
        height
    };
    let mut prev_viewport_top = if height_changed {
        (previous_buffer_length - height).max(0.0)
    } else {
        tui.previous_viewport_top()
    };
    let mut viewport_top = prev_viewport_top;
    let mut hardware_cursor_row = tui.hardware_cursor_row();
    let compute_line_diff = |target_row: f64,
                             hardware_cursor_row: f64,
                             prev_viewport_top: f64,
                             viewport_top: f64|
     -> f64 {
        let current_screen_row = hardware_cursor_row - prev_viewport_top;
        let target_screen_row = target_row - viewport_top;
        target_screen_row - current_screen_row
    };

    let rendered = tui.render_children(width)?;
    let mut new_lines = tui.resolve_fake_cursors(rendered)?;

    if tui.has_overlay_entries() {
        new_lines = tui.composite_overlays(new_lines, width, height)?;
    }

    let cursor_pos = tui.extract_cursor_position(&mut new_lines, height);

    new_lines = tui.apply_line_resets(new_lines);

    let previous_lines_len = tui.previous_lines().len() as f64;
    let previous_lines_snapshot: Vec<String> = tui.previous_lines().to_vec();

    if previous_lines_len == 0.0 && !width_changed && !height_changed {
        full_render(tui, false, new_lines, cursor_pos, width, height);
        return Ok(());
    }

    if width_changed {
        full_render(tui, true, new_lines, cursor_pos, width, height);
        return Ok(());
    }

    if height_changed && !tui.terminal.tui_is_termux_session() {
        full_render(tui, true, new_lines, cursor_pos, width, height);
        return Ok(());
    }

    if tui.get_clear_on_shrink()
        && (new_lines.len() as f64) < tui.max_lines_rendered()
        && !tui.has_overlay_entries()
    {
        full_render(tui, true, new_lines, cursor_pos, width, height);
        return Ok(());
    }

    let mut first_changed: f64 = -1.0;
    let mut last_changed: f64 = -1.0;
    let max_lines = (new_lines.len() as f64).max(previous_lines_len);
    let mut i = 0.0;
    while i < max_lines {
        let old_line = if i < previous_lines_len { previous_lines_snapshot[i as usize].as_str() } else { "" };
        let new_line = if i < new_lines.len() as f64 { new_lines[i as usize].as_str() } else { "" };
        if old_line != new_line {
            if first_changed == -1.0 {
                first_changed = i;
            }
            last_changed = i;
        }
        i += 1.0;
    }
    let appended_lines = new_lines.len() as f64 > previous_lines_len;
    if appended_lines {
        if first_changed == -1.0 {
            first_changed = previous_lines_len;
        }
        last_changed = new_lines.len() as f64 - 1.0;
    }
    if first_changed != -1.0 {
        let (fc, lc) = expand_changed_range_for_kitty_images(tui, first_changed, last_changed, &new_lines);
        first_changed = fc;
        last_changed = lc;
    }
    let append_start = appended_lines && first_changed == previous_lines_len && first_changed > 0.0;

    if first_changed == -1.0 {
        tui.position_hardware_cursor(cursor_pos, new_lines.len() as f64);
        tui.set_previous_viewport_top(prev_viewport_top);
        tui.set_previous_height(height);
        return Ok(());
    }

    if first_changed >= new_lines.len() as f64 {
        if previous_lines_len > new_lines.len() as f64 {
            let mut chunks: Vec<String> = Vec::new();
            let delete_buffer =
                delete_changed_kitty_images(first_changed, last_changed, &previous_lines_snapshot);
            {
                let mut output = BoundedTerminalWriter::new();
                output.append("\x1b[?2026h", &mut chunks);
                output.append(&delete_buffer, &mut chunks);
                let target_row = (new_lines.len() as f64 - 1.0).max(0.0);
                if target_row < prev_viewport_top {
                    full_render(tui, true, new_lines, cursor_pos, width, height);
                    return Ok(());
                }
                let line_diff = compute_line_diff(target_row, hardware_cursor_row, prev_viewport_top, viewport_top);
                if line_diff > 0.0 {
                    output.append(&format!("\x1b[{}B", js_number_str(line_diff)), &mut chunks);
                } else if line_diff < 0.0 {
                    output.append(&format!("\x1b[{}A", js_number_str(-line_diff)), &mut chunks);
                }
                output.append("\r", &mut chunks);
                let extra_lines = previous_lines_len - new_lines.len() as f64;
                if extra_lines > height {
                    full_render(tui, true, new_lines, cursor_pos, width, height);
                    return Ok(());
                }
                let clear_start_offset = if new_lines.is_empty() { 0.0 } else { 1.0 };
                if extra_lines > 0.0 && clear_start_offset > 0.0 {
                    output.append(&format!("\x1b[{}B", js_number_str(clear_start_offset)), &mut chunks);
                }
                let mut j = 0.0;
                while j < extra_lines {
                    output.append("\r\x1b[2K", &mut chunks);
                    if j < extra_lines - 1.0 {
                        output.append("\x1b[1B", &mut chunks);
                    }
                    j += 1.0;
                }
                let move_back = (extra_lines - 1.0 + clear_start_offset).max(0.0);
                if move_back > 0.0 {
                    output.append(&format!("\x1b[{}A", js_number_str(move_back)), &mut chunks);
                }
                output.append("\x1b[?2026l", &mut chunks);
                output.flush(&mut chunks);
            }
            for chunk in &chunks {
                tui.terminal.tui_write(chunk);
            }
            let target_row = (new_lines.len() as f64 - 1.0).max(0.0);
            tui.set_cursor_row(target_row);
            tui.set_hardware_cursor_row(target_row);
        }
        tui.position_hardware_cursor(cursor_pos, new_lines.len() as f64);
        tui.set_previous_lines(new_lines.clone());
        tui.set_previous_kitty_image_ids(collect_kitty_image_ids(&new_lines));
        tui.set_previous_width(width);
        tui.set_previous_height(height);
        tui.set_previous_viewport_top(prev_viewport_top);
        return Ok(());
    }

    if first_changed < prev_viewport_top {
        full_render(tui, true, new_lines, cursor_pos, width, height);
        return Ok(());
    }

    let mut chunks: Vec<String> = Vec::new();
    let delete_buffer = delete_changed_kitty_images(first_changed, last_changed, &previous_lines_snapshot);
    let mut crash: Option<String> = None;
    let mut output = BoundedTerminalWriter::new();
    output.append("\x1b[?2026h", &mut chunks);
    output.append(&delete_buffer, &mut chunks);
    let prev_viewport_bottom = prev_viewport_top + height - 1.0;
    let move_target_row = if append_start { first_changed - 1.0 } else { first_changed };
    if move_target_row > prev_viewport_bottom {
        let current_screen_row = (height - 1.0).min(hardware_cursor_row - prev_viewport_top).max(0.0);
        let move_to_bottom = height - 1.0 - current_screen_row;
        if move_to_bottom > 0.0 {
            output.append(&format!("\x1b[{}B", js_number_str(move_to_bottom)), &mut chunks);
        }
        let scroll = move_target_row - prev_viewport_bottom;
        if scroll > 0.0 {
            output.append(&"\r\n".repeat(js_repeat_count(scroll)), &mut chunks);
        }
        prev_viewport_top += scroll;
        viewport_top += scroll;
        hardware_cursor_row = move_target_row;
    }

    let line_diff = compute_line_diff(move_target_row, hardware_cursor_row, prev_viewport_top, viewport_top);
    if line_diff > 0.0 {
        output.append(&format!("\x1b[{}B", js_number_str(line_diff)), &mut chunks);
    } else if line_diff < 0.0 {
        output.append(&format!("\x1b[{}A", js_number_str(-line_diff)), &mut chunks);
    }

    output.append(if append_start { "\r\n" } else { "\r" }, &mut chunks);

    let render_end = last_changed.min(new_lines.len() as f64 - 1.0);
    let mut final_cursor_row = render_end;
    let mut i = first_changed;
    while i <= render_end {
        if i > first_changed {
            output.append("\r\n", &mut chunks);
        }
        let line = new_lines[i as usize].clone();
        let is_image = is_image_line(&line);
        let image_reserved_rows =
            if is_image { get_kitty_image_reserved_rows(&new_lines, i, Some(render_end)) } else { 1.0 };
        if image_reserved_rows > 1.0 {
            let image_start_screen_row = i - viewport_top;
            if image_start_screen_row < 0.0 || image_start_screen_row + image_reserved_rows > height {
                full_render(tui, true, new_lines, cursor_pos, width, height);
                return Ok(());
            }

            output.append("\x1b[2K", &mut chunks);
            let mut row = 1.0;
            while row < image_reserved_rows {
                output.append("\r\n\x1b[2K", &mut chunks);
                row += 1.0;
            }
            output.append(&format!("\x1b[{}A", js_number_str(image_reserved_rows - 1.0)), &mut chunks);
            output.append(&line, &mut chunks);
            output.append(&format!("\x1b[{}B", js_number_str(image_reserved_rows - 1.0)), &mut chunks);
            i += image_reserved_rows - 1.0;
            i += 1.0;
            continue;
        }

        output.append("\x1b[2K", &mut chunks);
        if !is_image && visible_width(&line) as f64 > width {
            let log_dir = tui.log_directory.clone().unwrap_or_else(|| "/tmp".to_string());
            let crash_log_path = format!("{log_dir}/{CRASH_LOG_FILE}");
            let error_msg = format!(
                "Rendered line {} exceeds terminal width ({} > {}).\n\n\
                 This is likely caused by a custom TUI component not truncating its output.\n\
                 Use visibleWidth() to measure and truncateToWidth() to truncate lines.\n\n\
                 Debug log written to: {}",
                js_number_str(i),
                js_number_str(visible_width(&line) as f64),
                js_number_str(width),
                crash_log_path,
            );
            crash = Some(error_msg);
            break;
        }
        output.append(&line, &mut chunks);
        i += 1.0;
    }

    if crash.is_none() {
        if previous_lines_len > new_lines.len() as f64 {
            if render_end < new_lines.len() as f64 - 1.0 {
                let move_down = new_lines.len() as f64 - 1.0 - render_end;
                output.append(&format!("\x1b[{}B", js_number_str(move_down)), &mut chunks);
                final_cursor_row = new_lines.len() as f64 - 1.0;
            }
            let extra_lines = previous_lines_len - new_lines.len() as f64;
            let mut j = new_lines.len() as f64;
            while j < previous_lines_len {
                output.append("\r\n\x1b[2K", &mut chunks);
                j += 1.0;
            }
            output.append(&format!("\x1b[{}A", js_number_str(extra_lines)), &mut chunks);
        }

        output.append("\x1b[?2026l", &mut chunks);
        output.flush(&mut chunks);
    }
    drop(output);
    if let Some(error_msg) = crash {
        let _ = tui.stop(TuiStopOptions::default());
        return Err(error_msg);
    }

    for chunk in &chunks {
        tui.terminal.tui_write(chunk);
    }

    tui.set_cursor_row((new_lines.len() as f64 - 1.0).max(0.0));
    tui.set_hardware_cursor_row(final_cursor_row);
    tui.set_max_lines_rendered(tui.max_lines_rendered().max(new_lines.len() as f64));
    tui.set_previous_viewport_top(prev_viewport_top.max(final_cursor_row - height + 1.0));

    tui.position_hardware_cursor(cursor_pos, new_lines.len() as f64);

    tui.set_previous_lines(new_lines.clone());
    tui.set_previous_kitty_image_ids(collect_kitty_image_ids(&new_lines));
    tui.set_previous_width(width);
    tui.set_previous_height(height);
    Ok(())
}

fn full_render<T: TuiTerminal>(
    tui: &mut TuiBase<T>,
    clear: bool,
    new_lines: Vec<String>,
    cursor_pos: Option<(f64, f64)>,
    width: f64,
    height: f64,
) {
    tui.full_redraw_count += 1.0;
    let previous_ids: Vec<f64> = tui.previous_kitty_image_ids().to_vec();
    let mut chunks: Vec<String> = Vec::new();
    let height_lines = new_lines.len() as f64;
    {
        let mut output = BoundedTerminalWriter::new();
        output.append("\x1b[?2026h", &mut chunks); // Begin synchronized output
        if clear {
            output.append(&delete_kitty_images(&previous_ids), &mut chunks);
            output.append("\x1b[2J\x1b[H\x1b[3J", &mut chunks); // Clear screen, home, scrollback
        }
        let mut i = 0.0;
        while i < height_lines {
            if i > 0.0 {
                output.append("\r\n", &mut chunks);
            }
            let line = new_lines[i as usize].clone();
            let is_image = is_image_line(&line);
            let image_reserved_rows =
                if is_image { get_kitty_image_reserved_rows(&new_lines, i, None) } else { 1.0 };
            if image_reserved_rows > 1.0 && image_reserved_rows <= height {
                let mut row = 1.0;
                while row < image_reserved_rows {
                    output.append("\r\n", &mut chunks);
                    row += 1.0;
                }
                output.append(&format!("\x1b[{}A", js_number_str(image_reserved_rows - 1.0)), &mut chunks);
                output.append(&line, &mut chunks);
                output.append(&format!("\x1b[{}B", js_number_str(image_reserved_rows - 1.0)), &mut chunks);
                i += image_reserved_rows - 1.0;
                i += 1.0;
                continue;
            }
            output.append(&line, &mut chunks);
            i += 1.0;
        }
        output.append("\x1b[?2026l", &mut chunks); // End synchronized output
        output.flush(&mut chunks);
    }
    for chunk in &chunks {
        tui.terminal.tui_write(chunk);
    }
    let cursor_row = (height_lines - 1.0).max(0.0);
    tui.set_cursor_row(cursor_row);
    tui.set_hardware_cursor_row(cursor_row);
    let new_max = if clear { height_lines } else { tui.max_lines_rendered().max(height_lines) };
    tui.set_max_lines_rendered(new_max);
    let buffer_length = height.max(height_lines);
    tui.set_previous_viewport_top((buffer_length - height).max(0.0));
    tui.position_hardware_cursor(cursor_pos, height_lines);
    tui.set_previous_lines(new_lines.clone());
    tui.set_previous_kitty_image_ids(collect_kitty_image_ids(&new_lines));
    tui.set_previous_width(width);
    tui.set_previous_height(height);
}

/// `getKittyImageReservedRows(lines, index, maxIndex = lines.length - 1)`.
fn get_kitty_image_reserved_rows(lines: &[String], index: f64, max_index: Option<f64>) -> f64 {
    let default_max = lines.len() as f64 - 1.0;
    let max_index = max_index.unwrap_or(default_max);
    let rows = extract_kitty_image_rows(lines.get(index as usize).map(String::as_str).unwrap_or(""));
    if rows <= 1.0 {
        return 1.0;
    }
    let max_rows = rows.min(max_index - index + 1.0).min(lines.len() as f64 - index);
    let mut reserved_rows = 1.0;
    while reserved_rows < max_rows {
        let line = lines.get((index + reserved_rows) as usize).map(String::as_str).unwrap_or("");
        if is_image_line(line) || visible_width(line) > 0 {
            break;
        }
        reserved_rows += 1.0;
    }
    reserved_rows
}

/// `expandChangedRangeForKittyImages(firstChanged, lastChanged, newLines)`.
fn expand_changed_range_for_kitty_images<T: TuiTerminal>(
    tui: &TuiBase<T>,
    first_changed: f64,
    last_changed: f64,
    new_lines: &[String],
) -> (f64, f64) {
    let mut expanded_first = first_changed;
    let mut expanded_last = last_changed;
    let mut expand_for_lines = |lines: &[String]| {
        for (idx, line) in lines.iter().enumerate() {
            let idx = idx as f64;
            if extract_kitty_image_ids(line).is_empty() {
                continue;
            }
            let block_end = idx + get_kitty_image_reserved_rows(lines, idx, None) - 1.0;
            if idx >= first_changed || (idx <= last_changed && block_end >= first_changed) {
                expanded_first = expanded_first.min(idx);
                expanded_last = expanded_last.max(block_end);
            }
        }
    };
    expand_for_lines(tui.previous_lines());
    expand_for_lines(new_lines);
    (expanded_first, expanded_last)
}

fn delete_changed_kitty_images(
    first_changed: f64,
    last_changed: f64,
    previous_lines: &[String],
) -> String {
    if first_changed < 0.0 || last_changed < first_changed {
        return String::new();
    }
    let mut ids: Vec<f64> = Vec::new();
    let max_line = last_changed.min(previous_lines.len() as f64 - 1.0);
    let mut i = first_changed;
    while i <= max_line {
        for id in extract_kitty_image_ids(previous_lines.get(i as usize).map(String::as_str).unwrap_or("")) {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        i += 1.0;
    }
    delete_kitty_images(&ids)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kitty_header_parse() {
        let header = parse_kitty_image_header("\x1b_Ga=T,i=7,q=2;payload\x1b\\").expect("header");
        assert_eq!(header.ids, vec![7.0]);
        assert_eq!(header.rows, 1.0);
        let header = parse_kitty_image_header("\x1b_Ga=T,i=3,r=4,q=2;x\x1b\\").expect("header");
        assert_eq!(header.ids, vec![3.0]);
        assert_eq!(header.rows, 4.0);
        let header = parse_kitty_image_header("\x1b_Gi=5=6;\x1b\\").expect("header");
        assert_eq!(header.ids, vec![5.0]);
        assert!(parse_kitty_image_header("\x1b_Gi=7\x1b\\").is_none());
        assert!(parse_kitty_image_header("plain").is_none());
        let header = parse_kitty_image_header("\x1b_Gi=2,r=1.5,q=2;x\x1b\\").expect("header");
        assert_eq!(header.rows, 1.0);
        let header = parse_kitty_image_header("\x1b_Gi=2,r=0,q=2;x\x1b\\").expect("header");
        assert_eq!(header.rows, 1.0);
        let header = parse_kitty_image_header("\x1b_Gi=2,r=4294967296,q=2;x\x1b\\").expect("header");
        assert_eq!(header.rows, 1.0);
        let header = parse_kitty_image_header("\x1b_Gi=2,r=4294967295,q=2;x\x1b\\").expect("header");
        assert_eq!(header.rows, 4294967295.0);
    }

    #[test]
    fn bounded_writer_chunking() {
        let mut sink: Vec<String> = Vec::new();
        {
            let mut writer = BoundedTerminalWriter::new();
            writer.append("abc", &mut sink);
            writer.append("def", &mut sink);
            writer.flush(&mut sink);
        }
        assert_eq!(sink, vec!["abcdef"]);
        let mut sink: Vec<String> = Vec::new();
        {
            let mut writer = BoundedTerminalWriter::new();
            writer.append(&"😀".repeat(524287), &mut sink); // 1.048.574 unit
            writer.append("😀", &mut sink);
            writer.flush(&mut sink);
            let total: usize = sink.iter().map(|w| w.chars().count()).sum();
            assert_eq!(total, 524288);
            assert!(sink.iter().all(|w| !w.contains('\u{FFFD}')));
        }
    }

    #[test]
    fn collect_ids_insertion_order() {
        let lines = vec![
            "a".to_string(),
            "\x1b_Gi=3;\x1b\\".to_string(),
            "\x1b_Gi=1;\x1b\\".to_string(),
            "\x1b_Gi=3;\x1b\\".to_string(),
        ];
        assert_eq!(collect_kitty_image_ids(&lines), vec![3.0, 1.0]);
    }
}
