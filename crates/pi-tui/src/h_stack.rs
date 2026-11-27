use crate::component::Component;
use crate::stack::{allocate_stack_sizes, StackAlign, StackComponent, StackEntryLike, MAX_SAFE_INTEGER};
use crate::tui_core::composite_tui_line;
use crate::utils::visible_width;

pub fn render_h_stack<E: StackEntryLike>(entries: &mut [E], gap: f64, align: StackAlign, width: f64) -> Result<Vec<String>, String> {
    let safe_width = 1.0f64.max(width);
    let visible: Vec<usize> = entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.entry_visible(safe_width, MAX_SAFE_INTEGER))
        .map(|(index, _)| index)
        .collect();
    if visible.is_empty() {
        return Ok(Vec::new());
    }

    let mut intrinsic_widths: Vec<f64> = Vec::new();
    for &index in &visible {
        let max_width = entries[index]
            .entry_component()
            .render(safe_width)?
            .iter()
            .map(|line| visible_width(line) as f64)
            .fold(0.0f64, f64::max);
        intrinsic_widths.push(max_width);
    }
    let visible_entries: Vec<&E> = visible.iter().map(|&i| &entries[i]).collect();
    let widths = allocate_stack_sizes(&visible_entries, &intrinsic_widths, Some(safe_width), gap);

    let mut rendered: Vec<Vec<String>> = Vec::new();
    for (position, &index) in visible.iter().enumerate() {
        if widths[position] == 0.0 {
            rendered.push(Vec::new());
        } else {
            rendered.push(entries[index].entry_component().render(widths[position])?);
        }
    }

    let height = rendered.iter().map(|lines| lines.len() as f64).fold(0.0f64, f64::max);
    let mut result: Vec<String> = vec![String::new(); height as usize];
    let mut x = 0.0;
    for (position, lines) in rendered.iter().enumerate() {
        let child_width = widths[position];
        let mut offset = 0.0;
        if align == StackAlign::Center {
            offset = ((height - lines.len() as f64) / 2.0).floor();
        } else if align == StackAlign::End {
            offset = height - lines.len() as f64;
        }
        for (row, line) in lines.iter().enumerate() {
            let target = row as f64 + offset;
            if target < 0.0 || target >= result.len() as f64 {
                continue;
            }
            let base = result[target as usize].clone();
            result[target as usize] = composite_tui_line(&base, line, x, child_width, safe_width);
        }
        x += child_width + gap;
    }
    Ok(result)
}

pub struct HStack {
    pub stack: StackComponent,
}

impl HStack {
    pub fn new(stack: StackComponent) -> Self {
        Self { stack }
    }
}

impl Component for HStack {
    fn render(&mut self, width: f64) -> Result<Vec<String>, String> {
        render_h_stack(&mut self.stack.entries, self.stack.gap, self.stack.align, width)
    }
}
