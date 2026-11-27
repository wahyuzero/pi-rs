use std::rc::Rc;

pub type EditorTextCallback = Rc<dyn Fn(&str)>;

pub trait EditorComponent: crate::component::Component {
    fn get_text(&self) -> String;

    fn set_text(&mut self, text: &str);

    fn handle_input(&mut self, data: &str);

    /// `onSubmit?` — callback submit (Enter).
    fn on_submit(&self) -> Option<EditorTextCallback> {
        None
    }

    fn on_change(&self) -> Option<EditorTextCallback> {
        None
    }

    fn add_to_history(&mut self, _text: &str) {}

    /// `insertTextAtCursor?(text)`.
    fn insert_text_at_cursor(&mut self, _text: &str) {}

    fn get_expanded_text(&self) -> String {
        self.get_text()
    }

    fn set_autocomplete_provider(&mut self) {}

    fn border_color(&self) -> Option<Rc<dyn Fn(&str) -> String>> {
        None
    }

    /// `setPaddingX?(padding)`.
    fn set_padding_x(&mut self, _padding: f64) {}

    /// `setAutocompleteMaxVisible?(maxVisible)`.
    fn set_autocomplete_max_visible(&mut self, _max_visible: f64) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::component::Component;
    use std::cell::RefCell;

    struct TestEditorComponent {
        text: RefCell<String>,
    }

    impl Component for TestEditorComponent {
        fn render(&mut self, _width: f64) -> Result<Vec<String>, String> {
            Ok(vec![self.text.borrow().clone()])
        }
    }

    impl EditorComponent for TestEditorComponent {
        fn get_text(&self) -> String {
            self.text.borrow().clone()
        }
        fn set_text(&mut self, text: &str) {
            *self.text.borrow_mut() = text.to_string();
        }
        fn handle_input(&mut self, data: &str) {
            self.text.borrow_mut().push_str(data);
        }
    }

    #[test]
    fn contract_interface_shape_and_default() {
        let mut editor = TestEditorComponent { text: RefCell::new("hello".into()) };
        assert_eq!(editor.get_text(), "hello");
        editor.set_text("new");
        assert_eq!(editor.get_text(), "new");
        editor.handle_input("!");
        assert_eq!(editor.get_text(), "new!");
        assert!(editor.on_submit().is_none());
        assert!(editor.on_change().is_none());
        assert!(editor.border_color().is_none());
        assert_eq!(editor.get_expanded_text(), editor.get_text()); // fallback getText()
        editor.add_to_history("h");
        editor.insert_text_at_cursor("i");
        editor.set_autocomplete_provider();
        editor.set_padding_x(2.0);
        editor.set_autocomplete_max_visible(5.0);
        assert_eq!(editor.render(10.0).expect("render"), vec!["new!".to_string()]);
    }
}
