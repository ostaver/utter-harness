//! Share an index for the same attachments without binding a turn to later drafts.

use super::app::UtterApp;
use crate::app_text::Language;
use crate::book::{BookIndex, index_book};
use crate::models::{AttachmentFile, Conversation};
use futures_util::future::{BoxFuture, FutureExt, Shared};
use gpui::Context;
use std::sync::{Arc, Weak};

type Books = Arc<Vec<BookIndex>>;
pub(super) type IndexVersion = Weak<Vec<BookIndex>>;
type Job = Shared<BoxFuture<'static, Option<Books>>>;

pub(super) enum BookReadiness {
    Empty,
    Indexing,
    Ready(Books),
    Failed,
}

impl BookReadiness {
    pub fn status(&self, text: Language) -> Option<&'static str> {
        match self {
            Self::Empty => Some(text.book_index_empty()),
            Self::Indexing => Some(text.book_index_loading()),
            Self::Failed => Some(text.book_index_failed()),
            Self::Ready(_) => None,
        }
    }

    pub fn version(&self) -> Option<IndexVersion> {
        match self {
            Self::Ready(books) => Some(Arc::downgrade(books)),
            _ => None,
        }
    }

    pub fn books(&self) -> &[BookIndex] {
        match self {
            Self::Ready(books) => books,
            _ => &[],
        }
    }
}

pub(super) struct BookJob {
    // IDs and lengths identify the immutable attachment contents, including
    // text that was shortened to fit a changed budget.
    key: Vec<(String, usize)>,
    result: Job,
}

impl BookJob {
    fn matches<'a>(&self, files: impl Iterator<Item = &'a AttachmentFile>) -> bool {
        self.key
            .iter()
            .map(|(id, len)| (id.as_str(), *len))
            .eq(files.map(|file| (file.id.as_str(), file.text.len())))
    }

    pub async fn wait(&self) -> Option<Books> {
        self.result.clone().await
    }

    fn readiness(&self) -> BookReadiness {
        match self.result.peek() {
            None => BookReadiness::Indexing,
            Some(None) => BookReadiness::Failed,
            Some(Some(books)) if books.is_empty() => BookReadiness::Empty,
            Some(Some(books)) => BookReadiness::Ready(Arc::clone(books)),
        }
    }
}

#[derive(Default)]
pub(super) struct BookCache {
    // Keep only weak references to turn-owned jobs; background chats can
    // share them, but finishing a turn doesn't cache a whole book forever.
    jobs: Vec<Weak<BookJob>>,
    current: Option<Arc<BookJob>>,
}

impl BookCache {
    fn get_or_start<'a>(
        &mut self,
        files: impl Iterator<Item = &'a AttachmentFile> + Clone,
        start: impl FnOnce(Vec<AttachmentFile>) -> Job,
    ) -> Option<(Arc<BookJob>, bool)> {
        files.clone().next()?;
        self.jobs.retain(|job| job.strong_count() > 0);
        if let Some(job) = self
            .jobs
            .iter()
            .filter_map(Weak::upgrade)
            .find(|job| job.matches(files.clone()))
        {
            return Some((job, false));
        }
        let key = files
            .clone()
            .map(|file| (file.id.clone(), file.text.len()))
            .collect();
        let job = Arc::new(BookJob {
            key,
            result: start(files.cloned().collect()),
        });
        self.jobs.push(Arc::downgrade(&job));
        Some((job, true))
    }

    pub(super) fn clear_current(&mut self) {
        self.current = None;
    }

    fn forget_current_failure(&mut self) -> bool {
        if !self
            .current
            .as_ref()
            .is_some_and(|job| matches!(job.readiness(), BookReadiness::Failed))
        {
            return false;
        }
        let failed = self.current.take().unwrap();
        self.jobs
            .retain(|job| !std::ptr::eq(job.as_ptr(), Arc::as_ptr(&failed)));
        true
    }
}

fn documents<'a>(
    chat: Option<&'a Conversation>,
    pending: &'a [AttachmentFile],
    filter: Option<&'a crate::compaction::ContextFilter>,
) -> impl Iterator<Item = &'a AttachmentFile> + Clone {
    chat.into_iter()
        .flat_map(|c| &c.messages)
        .filter(move |m| filter.is_none_or(|f| !f.messages.contains(&m.id)))
        .flat_map(|m| &m.attachments)
        .filter(move |a| filter.is_none_or(|f| !f.files.contains(&a.id)))
        .chain(pending)
        .filter(|file| file.kind != "IMAGE" && !file.text.trim().is_empty())
}

impl UtterApp {
    fn request_books(
        &mut self,
        chat: Option<&Conversation>,
        for_composer: bool,
        cx: &mut Context<Self>,
    ) -> Option<Arc<BookJob>> {
        let files = documents(
            chat,
            if for_composer {
                &self.pending_attachments
            } else {
                &[]
            },
            chat.and_then(|c| self.inspector.filters.get(&c.id)),
        );
        let runtime = &self.rt;
        let cache = self.books_cache.get_or_insert_with(BookCache::default);
        let requested = cache.get_or_start(files, |files| {
            runtime
                .spawn_blocking(move || {
                    Arc::new(
                        files
                            .iter()
                            .filter(|file| !file.text.trim().is_empty())
                            .map(index_book)
                            .collect(),
                    )
                })
                .map(Result::ok)
                .boxed()
                .shared()
        });
        if for_composer {
            cache.current = requested.as_ref().map(|(job, _)| Arc::clone(job));
        }
        let (job, new) = requested?;
        if new {
            let result = job.result.clone();
            let owner = Arc::downgrade(&job);
            cx.spawn(async move |this, cx| {
                result.await;
                let _ = this.update(cx, |this, cx| {
                    if this.is_book_mode()
                        && this
                            .books_cache
                            .as_ref()
                            .and_then(|cache| cache.current.as_ref())
                            .is_some_and(|current| {
                                std::ptr::eq(owner.as_ptr(), Arc::as_ptr(current))
                                    && current.matches(documents(
                                        this.active_chat(),
                                        &this.pending_attachments,
                                        this.active_id
                                            .as_ref()
                                            .and_then(|id| this.inspector.filters.get(id)),
                                    ))
                            })
                    {
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        Some(job)
    }

    pub(super) fn books_for_turn(
        &mut self,
        chat: &Conversation,
        cx: &mut Context<Self>,
    ) -> Option<Arc<BookJob>> {
        self.request_books(Some(chat), false, cx)
    }

    pub(super) fn book_readiness(&mut self, cx: &mut Context<Self>) -> BookReadiness {
        if !self.is_book_mode() {
            if let Some(cache) = &mut self.books_cache {
                cache.current = None;
            }
            return BookReadiness::Empty;
        }
        let chat = self
            .chats
            .iter()
            .find(|c| Some(&c.id) == self.active_id.as_ref())
            .cloned();
        self.request_books(chat.as_deref(), true, cx)
            .map_or(BookReadiness::Empty, |job| job.readiness())
    }

    pub(super) fn is_current_book_index(
        &mut self,
        displayed: &IndexVersion,
        cx: &mut Context<Self>,
    ) -> bool {
        matches!(self.book_readiness(cx), BookReadiness::Ready(books)
            if std::ptr::eq(Arc::as_ptr(&books), displayed.as_ptr()))
    }

    pub(super) fn retry_book_index(&mut self, cx: &mut Context<Self>) {
        if matches!(self.book_readiness(cx), BookReadiness::Failed)
            && self
                .books_cache
                .as_mut()
                .is_some_and(BookCache::forget_current_failure)
        {
            self.book_readiness(cx);
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::{Future, ready};
    use std::task::{Context, Poll, Waker};

    fn file() -> AttachmentFile {
        serde_json::from_value(serde_json::json!({
            "id":"doc", "name":"book.txt", "kind":"TXT", "size":8, "chars":8, "text":"Chapter 1: Introduction"
        })).unwrap()
    }

    fn poll(job: &BookJob) -> Poll<Option<Books>> {
        std::pin::pin!(job.wait()).poll(&mut Context::from_waker(Waker::noop()))
    }

    #[test]
    fn book_readiness_empty_image_and_removed_document() {
        let mut cache = BookCache::default();
        let request = |cache: &mut BookCache, files: &[AttachmentFile]| {
            cache
                .get_or_start(documents(None, files, None), |files| {
                    ready(Some(Arc::new(files.iter().map(index_book).collect())))
                        .boxed()
                        .shared()
                })
                .map(|(job, _)| job)
        };
        let mut image = file();
        image.kind = "IMAGE".into();
        assert!(request(&mut cache, &[]).is_none());
        assert!(request(&mut cache, &[image]).is_none());
        let removed = request(&mut cache, &[file()]).unwrap();
        assert!(matches!(removed.readiness(), BookReadiness::Indexing));
        assert!(request(&mut cache, &[]).is_none());
        assert!(matches!(poll(&removed), Poll::Ready(Some(_))));
        assert!(request(&mut cache, &[]).is_none());
    }

    #[test]
    fn book_readiness_two_consumers_wait_for_the_same_job() {
        let mut cache = BookCache::default();
        let files = [file()];
        let (tx, rx) = tokio::sync::oneshot::channel();
        let (job, new) = cache
            .get_or_start(documents(None, &files, None), |_| {
                rx.map(|result| result.ok()).boxed().shared()
            })
            .unwrap();
        assert!(new);
        let (same, new) = cache
            .get_or_start(documents(None, &files, None), |_| {
                panic!("duplicate indexing job")
            })
            .unwrap();
        assert!(!new);
        assert!(poll(&job).is_pending());
        assert!(matches!(same.readiness(), BookReadiness::Indexing));
        tx.send(Arc::new(vec![index_book(&files[0])])).unwrap();
        assert!(matches!(poll(&same), Poll::Ready(Some(_))));
        assert_eq!(
            job.readiness().books()[0].chapters[0].title,
            "Chapter 1: Introduction"
        );
    }

    #[test]
    fn book_readiness_a_turn_keeps_its_submitted_documents() {
        let mut cache = BookCache::default();
        let mut chat: Conversation = serde_json::from_value(serde_json::json!({
            "id": "chat", "title": "test", "createdAt": 0, "updatedAt": 0,
            "messages": [{"role": "user", "id": "message", "content": ""}]
        }))
        .unwrap();
        chat.messages[0].attachments.push(file());
        let mut draft = file();
        draft.id = "next".into();
        let pending = [draft];
        let mut excluded = crate::compaction::ContextFilter::default();
        excluded
            .files
            .insert(chat.messages[0].attachments[0].id.clone());
        assert!(
            documents(Some(&chat), &[], Some(&excluded))
                .next()
                .is_none()
        );
        excluded.files.clear();
        excluded.messages.insert("message".into());
        assert_eq!(
            documents(Some(&chat), &pending, Some(&excluded))
                .map(|a| a.id.as_str())
                .collect::<Vec<_>>(),
            ["next"]
        );
        let start = |files: Vec<AttachmentFile>| {
            ready(Some(Arc::new(files.iter().map(index_book).collect())))
                .boxed()
                .shared()
        };

        let (turn, _) = cache
            .get_or_start(documents(Some(&chat), &[], None), start)
            .unwrap();
        let (preview, _) = cache
            .get_or_start(documents(Some(&chat), &pending, None), start)
            .unwrap();
        assert!(matches!(poll(&preview), Poll::Ready(Some(books)) if books.len() == 2));
        let (same_turn, new) = cache
            .get_or_start(documents(Some(&chat), &[], None), start)
            .unwrap();
        assert!(!new);
        assert!(Arc::ptr_eq(&turn, &same_turn));
        assert!(matches!(poll(&same_turn), Poll::Ready(Some(books)) if books.len() == 1));
    }

    #[test]
    fn book_readiness_failure_retries_only_when_requested() {
        let mut cache = BookCache::default();
        let files = [file()];
        let mut starts = 0;
        let mut request = |cache: &mut BookCache| {
            cache
                .get_or_start(documents(None, &files, None), |files| {
                    starts += 1;
                    ready((starts > 1).then(|| Arc::new(files.iter().map(index_book).collect())))
                        .boxed()
                        .shared()
                })
                .unwrap()
                .0
        };
        let failure = request(&mut cache);
        cache.current = Some(Arc::clone(&failure));
        assert!(matches!(poll(&failure), Poll::Ready(None)));
        assert!(matches!(
            request(&mut cache).readiness(),
            BookReadiness::Failed
        ));
        assert!(cache.forget_current_failure());
        assert!(!cache.forget_current_failure());
        let retry = request(&mut cache);
        cache.current = Some(Arc::clone(&retry));
        assert!(!cache.forget_current_failure());
        assert!(matches!(poll(&retry), Poll::Ready(Some(_))));
        assert_eq!(request(&mut cache).readiness().books().len(), 1);
        assert_eq!(starts, 2);
    }
}
