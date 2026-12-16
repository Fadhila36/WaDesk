//! Experimental native client state. This module has no connection to WhatsApp
//! and does not alter the existing WebView or MCP backends.
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub id: String,
    pub text: String,
    pub outgoing: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Conversation {
    pub title: String,
    pub unread: u32,
    pub messages: Vec<Message>,
}

#[derive(Debug, Default)]
pub struct NativeState {
    accounts: HashMap<String, HashMap<String, Conversation>>,
}

impl NativeState {
    pub fn conversation(&self, account: &str, chat: &str) -> Option<&Conversation> {
        self.accounts.get(account)?.get(chat)
    }

    /// Apply a backend event once. Chat and message IDs are scoped to an account.
    pub fn receive(&mut self, account: &str, chat: &str, title: &str, message: Message) -> bool {
        let conversation = self
            .accounts
            .entry(account.to_owned())
            .or_default()
            .entry(chat.to_owned())
            .or_default();
        if conversation
            .messages
            .iter()
            .any(|existing| existing.id == message.id)
        {
            return false;
        }
        conversation.title = title.to_owned();
        if !message.outgoing {
            conversation.unread = conversation.unread.saturating_add(1);
        }
        conversation.messages.push(message);
        true
    }

    pub fn mark_read(&mut self, account: &str, chat: &str) -> bool {
        match self
            .accounts
            .get_mut(account)
            .and_then(|chats| chats.get_mut(chat))
        {
            Some(conversation) => {
                conversation.unread = 0;
                true
            }
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn events_are_deduplicated_and_scoped_to_the_account() {
        let mut state = NativeState::default();
        let message = Message {
            id: "m1".into(),
            text: "hello".into(),
            outgoing: false,
        };
        assert!(state.receive("a", "chat", "First", message.clone()));
        assert!(!state.receive("a", "chat", "First", message.clone()));
        assert!(state.receive("b", "chat", "Second", message));
        assert!(state.mark_read("a", "chat"));
        assert_eq!(state.conversation("a", "chat").unwrap().unread, 0);
        assert_eq!(state.conversation("b", "chat").unwrap().unread, 1);
    }
}
