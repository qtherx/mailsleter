mod subscriber;

pub use subscriber::{NewSubscriber, SubscriberEmail, SubscriberName};

use crate::routes::FormData;

impl TryFrom<FormData> for NewSubscriber {
    type Error = String;

    fn try_from(value: FormData) -> Result<Self, Self::Error> {
        let name = SubscriberName::parse(value.name)?;

        let email = SubscriberEmail::parse(value.email)?;

        Ok(Self { email, name })
    }
}
