use crate::domain::SubscriberEmail;
use reqwest::Client;
use secrecy::{ExposeSecret, SecretString};
use serde::Serialize;

#[derive(Clone)]
pub struct EmailClient {
    http_client: Client,
    base_url: String,
    sandbox_domain: String,
    sender: String,
    api_key: SecretString,
}

#[derive(Serialize)]
struct SendEmailRequest {
    from: String,
    to: String,
    subject: String,
    html: String,
    text: String,
}

impl EmailClient {
    pub fn new(
        base_url: String,
        api_key: SecretString,
        sender: String,
        sandbox_domain: String,
        timeout: std::time::Duration,
    ) -> Self {
        let http_client = Client::builder()
            .timeout(timeout)
            .build()
            .expect("Failed to build HTTP client");

        Self {
            http_client,
            base_url,
            api_key,
            sender,
            sandbox_domain,
        }
    }

    pub async fn send_email(
        &self,
        recipient: &SubscriberEmail,
        subject: &str,
        html_content: &str,
        text_content: &str,
    ) -> Result<(), reqwest::Error> {
        let url = format!("{}/v3/{}/messages", self.base_url, self.sandbox_domain);
        let request_body = SendEmailRequest {
            from: self.sender.clone(),
            to: recipient.as_ref().to_string(),
            subject: subject.to_string(),
            html: html_content.to_string(),
            text: text_content.to_string(),
        };

        self.http_client
            .post(&url)
            .basic_auth("api", Some(self.api_key.expose_secret()))
            .form(&request_body)
            .send()
            .await?
            .error_for_status()?;

        Ok(())
    }
}
