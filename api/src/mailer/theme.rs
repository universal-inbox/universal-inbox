use mailgen::{
    Action, Branding, Email,
    themes::{TemplateContext, Theme},
};
use minijinja::{Environment, Value, context};
use thiserror::Error;

// The `.html` suffix turns on minijinja's HTML escaping.
const HTML_TEMPLATE_NAME: &str = "email.html";
const LOGO_MAX_HEIGHT: u32 = 50;

#[derive(Debug, Error)]
pub enum EmailThemeError {
    #[error("Failed to render email template: {0}")]
    Render(#[from] minijinja::Error),
    #[error("Failed to inline email CSS: {0}")]
    InlineCss(#[from] css_inline::InlineError),
}

/// The text version only renders the parts that `EmailTemplate::build_email_body` sets.
pub struct EmailTheme {
    environment: Environment<'static>,
}

impl EmailTheme {
    pub fn new() -> Result<Self, EmailThemeError> {
        let mut environment = Environment::new();
        environment.add_template(HTML_TEMPLATE_NAME, include_str!("template.html"))?;
        Ok(Self { environment })
    }
}

impl Theme for EmailTheme {
    type Error = EmailThemeError;

    fn html(&self, context: &TemplateContext) -> Result<String, Self::Error> {
        let html = self
            .environment
            .get_template(HTML_TEMPLATE_NAME)?
            .render(context! {
                logo_max_height => LOGO_MAX_HEIGHT,
                ..Value::from_serialize(context)
            })?;
        Ok(css_inline::inline(&html)?)
    }

    fn text(&self, context: &TemplateContext) -> Result<String, Self::Error> {
        Ok(render_text(context.email, context.branding))
    }
}

fn render_text(email: &Email, branding: &Branding) -> String {
    let greeting = email
        .greeting
        .as_ref()
        .map(|greeting| without_control_chars(&greeting.to_string()));
    let intros = email
        .intros
        .iter()
        .flatten()
        .map(|intro| without_control_chars(intro));
    let actions = email
        .actions
        .iter()
        .flatten()
        .map(|Action { text, link, .. }| format!("{text}:\n{link}"));
    let outros = email
        .outros
        .iter()
        .flatten()
        .map(|outro| without_control_chars(outro));
    let sender = format!("{} - {}", branding.name, branding.link);
    let signature = match email.signature {
        Some(signature) => format!("{signature}\n{sender}"),
        None => sender,
    };

    let paragraphs = greeting
        .into_iter()
        .chain(intros)
        .chain(actions)
        .chain(outros)
        .chain([signature])
        .chain(branding.copyright.clone())
        .collect::<Vec<_>>();
    format!("{}\n", paragraphs.join("\n\n"))
}

fn without_control_chars(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).collect()
}
