use reqwest::StatusCode;

#[derive(Default)]
pub struct ContextApi {
    pub refusals: Vec<(String, StatusCode, String)>,
}
