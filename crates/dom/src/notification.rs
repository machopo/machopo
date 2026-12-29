//! Notifications (Blink's `modules/notifications`): a `Notification`, an
//! event target of its own (`EventTargetImpl`'s `notification`), which has
//! only what it was made with, as none is ever shown; and the
//! `requestPermission()` calls waiting for their answer, each with its
//! callback, the JS engine's. What the answer is is `dom_api`'s.

use std::cell::Cell;

use elise::{Gc, GcObject, HeapVector, JsEdge, LocalExternal};

use crate::{
    Cx, DomString, EventTargetImpl, ExecutionContext, StoredSerializedValue, names, sites,
};

/// What a notification was made with, its options as its attributes give
/// them.
#[derive(Debug, Clone)]
pub struct NotificationValues {
    pub title: DomString,
    pub dir: &'static str,
    pub lang: DomString,
    pub body: DomString,
    pub tag: DomString,
    /// Its URLs, serialized: empty for one not given, or that doesn't parse.
    pub image: DomString,
    pub icon: DomString,
    pub badge: DomString,
    pub vibrate: Vec<u32>,
    pub timestamp: f64,
    pub renotify: bool,
    pub silent: Option<bool>,
    pub require_interaction: bool,
    /// Serialized; none: `null`.
    pub data: Option<StoredSerializedValue>,
}

/// A `Notification`'s data.
#[derive(GcObject)]
pub struct NotificationData {
    values: LocalExternal<NotificationValues>,
    /// `data` deserialized, the engine's (the same object each time, made
    /// at the first read: `fresh`).
    data_value: JsEdge,
    fresh: Cell<bool>,
}

/// A `requestPermission()` call waiting for its answer.
#[derive(GcObject)]
pub struct NotificationPermissionRequest {
    promise: Cell<u64>,
    callback: JsEdge,
}

impl<'gc> Cx<'_, 'gc> {
    /// A new `Notification` of `context`'s, made with `values`.
    pub fn create_notification(
        &self,
        context: Gc<'gc, ExecutionContext>,
        values: NotificationValues,
    ) -> Gc<'gc, EventTargetImpl> {
        let target = self.create_event_target();
        self.set_event_target_context(target, Some(context));
        let data = self.gc.alloc_in(
            &sites::OTHER,
            NotificationDataInit {
                values: LocalExternal::new(values),
                data_value: (),
                fresh: Cell::new(false),
            },
        );
        target.notification.set(self.gc, Some(data));
        target
    }

    /// `error` fires at `notification`, of `context`'s, in a task: it may
    /// not be shown.
    pub fn queue_notification_error(
        &self,
        context: Gc<'gc, ExecutionContext>,
        notification: Gc<'gc, EventTargetImpl>,
    ) {
        self.queue_target_event(context, notification, names::event::ERROR);
    }

    fn notification_data(
        &self,
        notification: Gc<'gc, EventTargetImpl>,
    ) -> Gc<'gc, NotificationData> {
        notification
            .notification
            .get(self.gc)
            .expect("a Notification")
    }

    pub fn is_notification(&self, target: Gc<'gc, EventTargetImpl>) -> bool {
        target.notification.get(self.gc).is_some()
    }

    pub fn notification_values(
        &self,
        notification: Gc<'gc, EventTargetImpl>,
    ) -> &'gc NotificationValues {
        self.notification_data(notification).into_ref().values.get()
    }

    /// The deserialized `data`'s edge, and whether the engine made it.
    pub fn notification_data_edge(
        &self,
        notification: Gc<'gc, EventTargetImpl>,
    ) -> (&'gc JsEdge, bool) {
        let data = self.notification_data(notification).into_ref();
        (&data.data_value, data.fresh.get())
    }

    pub fn set_notification_data_fresh(&self, notification: Gc<'gc, EventTargetImpl>) {
        self.notification_data(notification).fresh.set(true);
    }

    /// A `requestPermission()` in `context` whose promise is numbered
    /// `promise`, answered in a task: its callback's edge, to be stored.
    pub fn request_notification_permission(
        &self,
        context: Gc<'gc, ExecutionContext>,
        promise: u64,
    ) -> &'gc JsEdge {
        let request = self.gc.alloc_in(
            &sites::OTHER,
            NotificationPermissionRequestInit {
                promise: Cell::new(promise),
                callback: (),
            },
        );
        let requests = match context.notification_requests.get(self.gc) {
            Some(requests) => requests,
            None => {
                let requests = HeapVector::new(self.gc, 1);
                context.notification_requests.set(self.gc, Some(requests));
                requests
            }
        };
        requests.push(self.gc, request);
        self.push_context_task(context, crate::window::NOTIFICATION_PERMISSION, promise);
        &request.into_ref().callback
    }

    /// The request in `context` whose promise is numbered `promise`, its
    /// task come: taken out.
    pub fn take_notification_permission_request(
        &self,
        context: Gc<'gc, ExecutionContext>,
        promise: u64,
    ) -> Option<Gc<'gc, NotificationPermissionRequest>> {
        let requests = context.notification_requests.get(self.gc)?;
        let index = (0..requests.len()).find(|&index| {
            requests
                .get(self.gc, index)
                .is_some_and(|request| request.promise.get() == promise)
        })?;
        let request = requests.get(self.gc, index);
        requests.remove(self.gc, index);
        request
    }

    /// The callback `request` was made with, if any.
    pub fn notification_permission_callback_edge(
        &self,
        request: Gc<'gc, NotificationPermissionRequest>,
    ) -> &'gc JsEdge {
        &request.into_ref().callback
    }
}
