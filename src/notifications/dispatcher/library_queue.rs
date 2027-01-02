//! Share only identical pending library operations. Each outbox delivery
//! still records its own acknowledgement, and new events after dispatch
//! always schedule another scan so later files cannot be missed.
use super::*;
use crate::notifications::transport::{Body, Outgoing};
use std::collections::HashMap;
use tokio::sync::{Mutex, OnceCell};

const WINDOW: Duration = Duration::from_millis(500);
type Key = (uuid::Uuid, i64, &'static str, String);
type Batch = (Instant, Arc<OnceCell<Result<(), DeliveryError>>>);

#[derive(Default)]
pub(super) struct MediaServerUpdateQueue(Mutex<HashMap<Key, Batch>>);

fn update(implementation: &str, request: &Outgoing) -> bool {
    match implementation {
        "plex" => true, // Section discovery has already completed.
        "kodi" => {
            matches!(&request.body, Body::Json(rpc) if matches!(rpc["method"].as_str(), Some("VideoLibrary.Scan" | "VideoLibrary.Clean")))
        }
        "media_browser" => {
            request.url.ends_with("/Library/Refresh")
                || request.url.ends_with("/Library/Media/Updated")
        }
        _ => false,
    }
}

impl MediaServerUpdateQueue {
    pub(super) async fn dispatch(
        &self,
        rt: &Runtime,
        msg: &Message,
        request: &Outgoing,
        key: Option<&CredentialKey>,
        send: impl Future<Output = Result<(), DeliveryError>>,
    ) -> Result<(), DeliveryError> {
        let n = &rt.notification;
        if msg.kind == EventKind::Test || !update(&n.implementation, request) {
            return send.await;
        }
        let id = (
            n.id,
            n.revision,
            Scope::Domain(msg.domain).as_str(),
            request.part_id(key),
        );
        self.batch(id, send).await
    }

    async fn batch(
        &self,
        id: Key,
        send: impl Future<Output = Result<(), DeliveryError>>,
    ) -> Result<(), DeliveryError> {
        let mut queue = self.0.lock().await;
        let now = Instant::now();
        queue.retain(|_, (deadline, _)| *deadline > now);
        if queue.len() >= DELIVERY_BATCH as usize && !queue.contains_key(&id) {
            drop(queue);
            return send.await;
        }
        let (deadline, result) = queue
            .entry(id)
            .or_insert_with(|| (now + WINDOW, Arc::default()))
            .clone();
        drop(queue);
        tokio::time::sleep_until(deadline).await;
        *result.get_or_init(|| send).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    #[tokio::test(start_paused = true)]
    async fn only_identical_operations_share_a_result_until_dispatch() {
        let queue = MediaServerUpdateQueue::default();
        let count = AtomicUsize::new(0);
        let key = (uuid::Uuid::new_v4(), 1, "tv", "scan".into());
        let send = || async {
            count.fetch_add(1, Ordering::Relaxed);
            Err(permanent("rejected"))
        };
        let (a, b, c) = tokio::join!(
            queue.batch(key.clone(), send()),
            queue.batch(key.clone(), send()),
            queue.batch((key.0, 1, "movies", "scan".into()), send())
        );
        assert_eq!(a, Err(permanent("rejected")));
        assert_eq!(a, b);
        assert_eq!(b, c);
        assert_eq!(count.load(Ordering::Relaxed), 2);
        assert!(queue.batch(key, send()).await.is_err());
        assert_eq!(count.load(Ordering::Relaxed), 3);
    }
}
