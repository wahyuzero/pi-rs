use crate::component::Component;
use crate::stack::{allocate_stack_sizes, StackComponent, StackEntryLike, MAX_SAFE_INTEGER};

pub fn render_v_stack<E: StackEntryLike>(entries: &mut [E], gap: f64, width: f64) -> Result<Vec<String>, String> {
    let viewport_width = 1.0f64.max(width);
    let viewport_height = MAX_SAFE_INTEGER;
    let visible: Vec<usize> = entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.entry_visible(viewport_width, viewport_height))
        .map(|(index, _)| index)
        .collect();
    let mut rendered: Vec<Vec<String>> = Vec::new();
    for &index in &visible {
        rendered.push(entries[index].entry_component().render(viewport_width)?);
    }
    let visible_entries: Vec<&E> = visible.iter().map(|&i| &entries[i]).collect();
    let intrinsic: Vec<f64> = rendered.iter().map(|lines| lines.len() as f64).collect();
    let sizes = allocate_stack_sizes(&visible_entries, &intrinsic, None, gap);

    let mut lines: Vec<String> = Vec::new();
    for (position, child_lines) in rendered.iter().enumerate() {
        if position > 0 {
            for _ in 0..crate::utils::js_loop_count(gap) {
                lines.push(String::new());
            }
        }
        let take = sizes[position] as usize;
        for line in child_lines.iter().take(take) {
            lines.push(line.clone());
        }
        for _ in child_lines.len()..take {
            lines.push(String::new());
        }
    }
    Ok(lines)
}

pub struct VStack {
    pub stack: StackComponent,
}

impl VStack {
    pub fn new(stack: StackComponent) -> Self {
        Self { stack }
    }
}

impl Component for VStack {
    fn render(&mut self, width: f64) -> Result<Vec<String>, String> {
        render_v_stack(&mut self.stack.entries, self.stack.gap, width)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stack::StackEntry;
    use crate::text::Text;
    use crate::truncated_text::TruncatedText;
    use crate::stack::VisibleSpec;

    fn stack(children: Vec<StackEntry>, gap: f64) -> StackComponent {
        StackComponent { entries: children, gap, align: crate::stack::StackAlign::Stretch }
    }

    #[test]
    fn vstack_stacks_with_gap() {
        let mut v = VStack::new(stack(
            vec![
                StackEntry { component: Box::new(Text::new("a", 0.0, 0.0, false)), basis: None, grow: None, shrink: None, min_size: None, max_size: None, visible: VisibleSpec::Always },
                StackEntry { component: Box::new(TruncatedText::new("b", 0.0, 0.0)), basis: None, grow: None, shrink: None, min_size: None, max_size: None, visible: VisibleSpec::Always },
            ],
            1.0,
        ));
        assert_eq!(v.render(10.0).unwrap(), ["a         ", "", "b         "]);
    }
}
