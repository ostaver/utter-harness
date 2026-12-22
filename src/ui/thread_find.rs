use crate::models::{Conversation, Message};
use std::ops::Range;
use std::rc::Rc;
use std::sync::{Arc, Weak};

#[derive(Debug, PartialEq, Eq)]
pub(super) enum FindChange {
    Unchanged,
    Reset,
    Splice { old: Range<usize>, count: usize },
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Hit {
    pub index: usize,
    id: Box<str>,
}

#[derive(Default)]
pub(super) struct ThreadFind {
    query: String,
    normalized: String,
    matcher: Option<regex::Regex>,
    version: Weak<Conversation>,
    hits: Option<Rc<Vec<Hit>>>,
    tail_dirty: bool,
    #[cfg(test)]
    scans: usize,
    #[cfg(test)]
    rows_checked: usize,
}

impl ThreadFind {
    pub fn hits(&self) -> Option<Rc<Vec<Hit>>> {
        self.hits.clone()
    }

    // Only a nonterminal SSE batch with a known assistant tail can carry the
    // prefix forward. Check the exact version *before* Arc::make_mut detaches it.
    pub fn streaming_tail(
        &self,
        chats: &[Arc<Conversation>],
        chat_id: &str,
        assistant_id: &str,
    ) -> Option<usize> {
        self.hits.as_ref()?;
        chats.iter().position(|chat| {
            std::ptr::eq(self.version.as_ptr(), Arc::as_ptr(chat))
                && chat.id == chat_id
                && chat
                    .messages
                    .last()
                    .is_some_and(|message| message.id == assistant_id)
        })
    }

    pub fn mark_tail_changed(&mut self, chat: &Arc<Conversation>) {
        self.version = Arc::downgrade(chat);
        self.tail_dirty = true;
    }

    fn refresh_tail(&mut self, chat: &Conversation) -> FindChange {
        let index = chat.messages.len() - 1;
        let message = &chat.messages[index];
        let hits = self.hits.as_mut().unwrap();
        #[cfg(test)]
        {
            self.rows_checked += 1;
        }
        let matched = hits.last().is_some_and(|hit| hit.index == index);
        let matches = message_matches_find(message, &self.normalized, self.matcher.as_ref());
        if matches == matched {
            return FindChange::Unchanged;
        }
        let hits = Rc::make_mut(hits);
        let end = hits.len();
        if matches {
            hits.push(Hit {
                index,
                id: message.id.as_str().into(),
            });
            FindChange::Splice {
                old: end..end,
                count: 1,
            }
        } else {
            hits.pop();
            FindChange::Splice {
                old: end - 1..end,
                count: 0,
            }
        }
    }

    pub fn refresh(&mut self, query: &str, chat: Option<&Arc<Conversation>>) -> FindChange {
        let query = query.trim();
        let query_changed = if query != self.query {
            self.query.clear();
            self.query.push_str(query);
            let normalized = query.to_lowercase();
            if normalized == self.normalized {
                false
            } else {
                self.matcher = (!normalized.is_empty())
                    .then(|| {
                        regex::RegexBuilder::new(&regex::escape(&normalized))
                            .case_insensitive(true)
                            .build()
                            .ok()
                    })
                    .flatten();
                self.normalized = normalized;
                true
            }
        } else {
            false
        };

        let tail_dirty = std::mem::take(&mut self.tail_dirty);
        let Some(chat) = chat.filter(|_| !self.normalized.is_empty()) else {
            self.version = Weak::new();
            return if self.hits.take().is_some() {
                FindChange::Reset
            } else {
                FindChange::Unchanged
            };
        };
        // Like the persistence snapshot, the weak reference pins the address
        // without keeping the chat alive. Arc::make_mut disassociates it even
        // when no strong clone exists and the edit keeps the same size.
        if !query_changed && std::ptr::eq(self.version.as_ptr(), Arc::as_ptr(chat)) {
            return if tail_dirty {
                self.refresh_tail(chat)
            } else {
                FindChange::Unchanged
            };
        }
        self.version = Arc::downgrade(chat);
        #[cfg(test)]
        {
            self.scans += 1;
            self.rows_checked += chat.messages.len();
        }
        let next = chat
            .messages
            .iter()
            .enumerate()
            .filter(|(_, message)| {
                message_matches_find(message, &self.normalized, self.matcher.as_ref())
            })
            .map(|(index, message)| Hit {
                index,
                id: message.id.as_str().into(),
            })
            .collect::<Vec<_>>();

        let change = match self.hits.as_deref() {
            Some(old) if !query_changed => {
                // The list resets separately when the active chat changes.
                let prefix = old
                    .iter()
                    .zip(&next)
                    .take_while(|(a, b)| a.id == b.id)
                    .count();
                let suffix = old[prefix..]
                    .iter()
                    .rev()
                    .zip(next[prefix..].iter().rev())
                    .take_while(|(a, b)| a.id == b.id)
                    .count();
                let old_end = old.len() - suffix;
                let count = next.len() - suffix - prefix;
                if prefix == old_end && count == 0 {
                    if old == &next {
                        return FindChange::Unchanged;
                    }
                    // Original indexes moved, but the visible rows didn't.
                    FindChange::Unchanged
                } else {
                    FindChange::Splice {
                        old: prefix..old_end,
                        count,
                    }
                }
            }
            _ => FindChange::Reset,
        };
        self.hits = Some(Rc::new(next));
        change
    }
}

fn message_matches_find(message: &Message, query: &str, matcher: Option<&regex::Regex>) -> bool {
    let contains = |text: &str| match matcher {
        Some(r) => r.is_match(text),
        None => text.to_lowercase().contains(query),
    };
    contains(&message.content)
        || message.thinking.as_deref().is_some_and(contains)
        || message.attachments.iter().any(|file| contains(&file.name))
        || message.tool_info.as_ref().is_some_and(|info| {
            contains(&info.name)
                || contains(&info.args)
                || info.summary.as_deref().is_some_and(contains)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn thread(id: &str, texts: impl IntoIterator<Item = &'static str>) -> Arc<Conversation> {
        let messages = texts
            .into_iter()
            .enumerate()
            .map(|(i, text)| json!({"id":i.to_string(), "role":"user", "content":text}))
            .collect::<Vec<_>>();
        Arc::new(
            serde_json::from_value(json!({
                "id":id, "title":"test", "createdAt":0, "updatedAt":0, "messages":messages
            }))
            .unwrap(),
        )
    }

    fn indexes(find: &ThreadFind) -> Vec<usize> {
        find.hits().unwrap().iter().map(|hit| hit.index).collect()
    }

    #[test]
    fn thread_find_remeasures_changed_hits_and_tracks_original_indexes() {
        let mut chat = thread("chat", ["hit", "not", "hit"]);
        let mut find = ThreadFind::default();
        assert_eq!(find.refresh("hit", Some(&chat)), FindChange::Reset);
        assert_eq!(indexes(&find), [0, 2]);

        let messages = &mut Arc::make_mut(&mut chat).messages;
        messages[0].content = "not".into();
        messages[1].content = "hit".into();
        assert_eq!(
            find.refresh("hit", Some(&chat)),
            FindChange::Splice {
                old: 0..1,
                count: 1
            },
        );
        assert_eq!(indexes(&find), [1, 2]);

        Arc::make_mut(&mut chat).messages.remove(0);
        assert_eq!(find.refresh("hit", Some(&chat)), FindChange::Unchanged);
        assert_eq!(indexes(&find), [0, 1]);
        Arc::make_mut(&mut chat).messages.remove(0);
        assert_eq!(
            find.refresh("hit", Some(&chat)),
            FindChange::Splice {
                old: 0..1,
                count: 0
            },
        );
        assert_eq!(indexes(&find), [0]);
    }

    #[test]
    fn thread_find_streaming_literal_cyrillic_and_clear() {
        let mut chat = thread("chat", ["точка", ""]);
        let mut find = ThreadFind::default();
        find.refresh(" ТОЧКА. ", Some(&chat));
        assert!(indexes(&find).is_empty());
        Arc::make_mut(&mut chat).messages[1]
            .content
            .push_str("точка.");
        assert_eq!(
            find.refresh(" ТОЧКА. ", Some(&chat)),
            FindChange::Splice {
                old: 0..0,
                count: 1
            },
        );
        assert_eq!(indexes(&find), [1]);
        assert_eq!(find.refresh("", Some(&chat)), FindChange::Reset);
        assert!(find.hits().is_none());
    }

    #[test]
    fn thread_find_searches_card_text_but_not_attachment_bodies() {
        let mut chat = thread("chat", ["", "", "", ""]);
        let messages = &mut Arc::make_mut(&mut chat).messages;
        messages[0].thinking = Some("thinking [needle]".into());
        messages[1].attachments.push(serde_json::from_value(json!({
            "id": "file", "name": "[needle].txt", "kind": "TXT", "size": 1, "chars": 1, "text": "x"
        })).unwrap());
        messages[2].tool_info = Some(crate::models::ToolInfo {
            summary: Some("result [needle]".into()),
            ..Default::default()
        });
        messages[3].attachments.push(serde_json::from_value(json!({
            "id": "other", "name": "private.txt", "kind": "TXT", "size": 8, "chars": 8, "text": "[needle]"
        })).unwrap());
        let mut find = ThreadFind::default();
        find.refresh("[needle]", Some(&chat));
        assert_eq!(indexes(&find), [0, 1, 2]);
    }

    #[test]
    fn thread_find_streaming_work_vs_full_scan() {
        let mut chats = [thread("active", std::iter::repeat_n("plain", 2_000))];
        let mut find = ThreadFind::default();
        let mut reference_rows = 0;
        let mut reference = Vec::new();
        let mut baseline_time = std::time::Duration::ZERO;
        let mut cached_time = std::time::Duration::ZERO;
        for frame in 0..=200 {
            if frame > 100 {
                let slot = find.streaming_tail(&chats, "active", "1999").unwrap();
                let msg = Arc::make_mut(&mut chats[slot]).messages.last_mut().unwrap();
                if frame == 150 {
                    msg.thinking = Some("needle".into());
                } else {
                    msg.content.push_str(" more");
                }
                find.mark_tail_changed(&chats[slot]);
            }
            let start = std::time::Instant::now();
            reference.clear();
            for (i, message) in chats[0].messages.iter().enumerate() {
                reference_rows += 1;
                if message_matches_find(message, "needle", None) {
                    reference.push(i);
                }
            }
            baseline_time += start.elapsed();
            let start = std::time::Instant::now();
            find.refresh("needle", Some(&chats[0]));
            cached_time += start.elapsed();
            assert_eq!(indexes(&find), reference);
            if frame == 100 || frame == 200 {
                eprintln!(
                    "Find after {frame} redraws: reference {reference_rows} rows in {baseline_time:?}, cache {} rows in {cached_time:?}",
                    find.rows_checked
                );
            }
        }
        assert_eq!(find.scans, 1);
        assert_eq!(find.rows_checked, 2_100);
        let slot = find.streaming_tail(&chats, "active", "1999").unwrap();
        Arc::make_mut(&mut chats[slot]).messages[1999]
            .content
            .push_str("late");
        find.mark_tail_changed(&chats[slot]);
        Arc::make_mut(&mut chats[slot]).messages[0].content = "needle".into();
        assert!(find.streaming_tail(&chats, "active", "1999").is_none());
        find.refresh("needle", Some(&chats[0]));
        assert_eq!(indexes(&find), [0, 1999]);
        find.refresh("late", Some(&chats[0]));
        assert_eq!(indexes(&find), [1999]);
    }

    #[test]
    fn thread_find_unchanged_redraw_scan_count() {
        let chat = thread("active", std::iter::repeat_n("Needle", 2_000));
        let mut other = thread("background", [""]);
        let mut find = ThreadFind::default();
        find.refresh("needle", Some(&chat));
        let hits = find.hits().unwrap();
        for _ in 0..100 {
            Arc::make_mut(&mut other).messages[0].content.push('x');
            assert_eq!(find.refresh("needle", Some(&chat)), FindChange::Unchanged);
        }
        assert_eq!(hits.len(), 2_000);
        assert!(Rc::ptr_eq(&hits, &find.hits().unwrap()));
        assert_eq!(find.scans, 1);
    }
}
