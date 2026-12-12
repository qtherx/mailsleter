use crate::domain::SubscriberEmail;
use reqwest::Client;
use secrecy::{ExposeSecret, SecretString};
use serde::Serialize;

#[derive(Clone, Debug)]
pub struct EmailClient {
    http_client: Client,
    base_url: String,
    sandbox_domain: String,
    sender: SubscriberEmail,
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
        sender: SubscriberEmail,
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
            from: self.sender.as_ref().to_string(),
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

#[cfg(test)]
mod tests {
    use super::*;
    use claims::assert_ok;
    use fake::Fake;
    use fake::faker::internet::en::SafeEmail;
    use fake::faker::lorem::en::{Paragraph, Sentence};
    use wiremock::matchers::{header, header_exists, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn email() -> SubscriberEmail {
        SubscriberEmail::parse(SafeEmail().fake()).unwrap()
    }

    fn email_client(base_url: String, sandbox_domain: String) -> EmailClient {
        EmailClient::new(
            base_url,
            SecretString::from("test-api-key".to_string()),
            email(),
            sandbox_domain,
            std::time::Duration::from_millis(200),
        )
    }

    #[tokio::test]
    async fn send_email_sends_the_expected_request() {
        let mock_server = MockServer::start().await;
        let client = email_client(mock_server.uri(), "testdomain".to_string());

        Mock::given(header_exists("Authorization"))
            .and(header("Content-Type", "application/x-www-form-urlencoded"))
            .and(path("/v3/testdomain/messages"))
            .and(method("POST"))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&mock_server)
            .await;

        let subject: String = Sentence(1..2).fake();
        let content: String = Paragraph(1..10).fake();

        let outcome = client
            .send_email(&email(), &subject, &content, &content)
            .await;
        assert_ok!(outcome);
    }
}
