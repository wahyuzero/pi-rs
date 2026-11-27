use crate::errors::McpFailure;

pub struct UnauthorizedContext {
    pub status: u16,
    pub www_authenticate: Option<String>,
    pub server_url: String,
    pub token: Option<String>,
}

pub trait AuthProvider {
    fn token(&mut self) -> Result<Option<String>, McpFailure>;

    fn has_on_unauthorized(&self) -> bool {
        true
    }

    fn on_unauthorized(&mut self, _context: &UnauthorizedContext) -> Result<(), McpFailure> {
        Ok(())
    }
}
