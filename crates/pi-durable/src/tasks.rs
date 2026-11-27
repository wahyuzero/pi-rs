pub struct Task<D> {
    /// `task.definition`.
    pub definition: D,
}

pub fn define_task<D>(definition: D) -> Task<D> {
    Task { definition }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn define_task_wraps_definition() {
        struct Def {
            name: String,
        }
        let task = define_task(Def { name: "t1".to_string() });
        assert_eq!(task.definition.name, "t1");
    }
}
