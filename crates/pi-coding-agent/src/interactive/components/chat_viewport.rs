use pi_tui::layout::{LayoutComponent, LayoutStackEntry, StackLayoutType};
use pi_tui::scroll_view::ScrollView;
use pi_tui::stack::{StackAlign, VisibleSpec};
use pi_tui::tui::ComponentRef;

struct ComponentRefLeaf(ComponentRef);

impl pi_tui::component::Component for ComponentRefLeaf {
    fn render(&mut self, width: f64) -> Result<Vec<String>, String> {
        self.0.borrow_mut().render(width)
    }
    fn invalidate(&mut self) {
        self.0.borrow_mut().invalidate();
    }
}

fn leaf(component: ComponentRef) -> LayoutComponent {
    LayoutComponent::Leaf(Box::new(ComponentRefLeaf(component)))
}

pub struct ChatViewport {
    pub root: LayoutComponent,
}

/// `createChatViewport(options)` — transcript follow-end + dock fixed.
pub fn create_chat_viewport(
    document: ComponentRef,
    pending_messages: ComponentRef,
    status: ComponentRef,
    editor: ComponentRef,
    footer: ComponentRef,
    widgets_above: Option<ComponentRef>,
    widgets_below: Option<ComponentRef>,
) -> Result<ChatViewport, String> {
    let transcript = ScrollView::new(
        leaf(document),
        &serde_json::json!({
            "follow": "end",
            "primary": true,
            "overscroll": "chain",
            "scrollbar": "auto",
        }),
    )?;

    // Dock: pendingMessages/status/[widgetsAbove]/editor(min 3)/
    // [widgetsBelow]/footer — shrink 1, minSize 0 (editor 3).
    let mut dock_entries: Vec<LayoutStackEntry> = Vec::new();
    let add_entry = |entries: &mut Vec<LayoutStackEntry>,
                         component: ComponentRef,
                         min_size: f64| {
        entries.push(LayoutStackEntry {
            component: leaf(component),
            basis: None,
            grow: None,
            shrink: Some(1.0),
            min_size: Some(min_size),
            max_size: None,
            visible: VisibleSpec::Always,
        });
    };
    add_entry(&mut dock_entries, pending_messages, 0.0);
    add_entry(&mut dock_entries, status, 0.0);
    if let Some(widgets_above) = widgets_above {
        add_entry(&mut dock_entries, widgets_above, 0.0);
    }
    add_entry(&mut dock_entries, editor, 3.0);
    if let Some(widgets_below) = widgets_below {
        add_entry(&mut dock_entries, widgets_below, 0.0);
    }
    add_entry(&mut dock_entries, footer, 0.0);
    let dock = LayoutComponent::Stack {
        layout_type: StackLayoutType::VStack,
        entries: dock_entries,
        gap: 0.0,
        align: StackAlign::Stretch,
    };

    // Root: transcript (basis 0 grow 1 shrink 1 min 1) + dock
    // (basis auto grow 0 shrink 1 min 1).
    let root = LayoutComponent::Stack {
        layout_type: StackLayoutType::VStack,
        entries: vec![
            LayoutStackEntry {
                component: LayoutComponent::Scroll(Box::new(transcript)),
                basis: Some(0.0),
                grow: Some(1.0),
                shrink: Some(1.0),
                min_size: Some(1.0),
                max_size: None,
                visible: VisibleSpec::Always,
            },
            LayoutStackEntry {
                component: dock,
                basis: None,
                grow: Some(0.0),
                shrink: Some(1.0),
                min_size: Some(1.0),
                max_size: None,
                visible: VisibleSpec::Always,
            },
        ],
        gap: 0.0,
        align: StackAlign::Stretch,
    };
    Ok(ChatViewport { root })
}

pub fn transcript_mut(root: &mut LayoutComponent) -> Option<&mut ScrollView> {
    match root {
        LayoutComponent::Stack { entries, .. } => match &mut entries[0].component {
            LayoutComponent::Scroll(scroll) => Some(scroll),
            _ => None,
        },
        _ => None,
    }
}
