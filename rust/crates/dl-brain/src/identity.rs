use crate::DiscordMessage;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextOrigin {
    AuthorOnly,
    OthersToo,
}

impl TextOrigin {
    pub fn written_by(writer_id: u64, author_id: u64) -> Self {
        if author_id != 0 && writer_id == author_id {
            Self::AuthorOnly
        } else {
            Self::OthersToo
        }
    }

    pub fn with(self, other: Self) -> Self {
        if self == Self::AuthorOnly {
            other
        } else {
            self
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MessagePlace {
    pub guild_id: Option<u64>,
    pub channel_id: u64,
    pub message_id: u64,
}

impl MessagePlace {
    pub fn asked_by(self, author_is_admin: bool, origin: TextOrigin) -> DiscordMessage {
        DiscordMessage {
            guild_id: self.guild_id,
            channel_id: self.channel_id,
            message_id: self.message_id,
            author_is_admin: author_is_admin && origin == TextOrigin::AuthorOnly,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn admin_rights_need_text_from_the_author_alone() {
        use TextOrigin::{AuthorOnly, OthersToo};

        let place = MessagePlace {
            guild_id: None,
            channel_id: 1,
            message_id: 2,
        };
        for (admin, origin, expected) in [
            (true, AuthorOnly, true),
            (true, OthersToo, false),
            (false, AuthorOnly, false),
            (false, OthersToo, false),
        ] {
            let message = place.asked_by(admin, origin);
            assert_eq!(message.author_is_admin, expected);
            assert_eq!((message.channel_id, message.message_id), (1, 2));
        }
        for (writer, author, expected) in [
            (7, 7, AuthorOnly),
            (8, 7, OthersToo),
            (0, 7, OthersToo),
            (0, 0, OthersToo),
        ] {
            assert_eq!(TextOrigin::written_by(writer, author), expected);
        }
        assert_eq!(AuthorOnly.with(AuthorOnly), AuthorOnly);
        assert_eq!(AuthorOnly.with(OthersToo), OthersToo);
        assert_eq!(OthersToo.with(AuthorOnly), OthersToo);
    }
}
