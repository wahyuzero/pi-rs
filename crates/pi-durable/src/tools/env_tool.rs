use crate::env::FileSystem;

pub fn require_env<'a, E>(env: Option<&'a mut E>) -> Result<&'a mut E, String> {
    match env {
        Some(env) => Ok(env),
        None => Err("No execution environment is configured".to_string()),
    }
}

pub type EnvOf<'a> = &'a mut dyn FileSystem;
