//! A navigator's `permissions` (Blink's `modules/permissions/permissions.h`),
//! a window's or a worker's: the same object each time, which the navigator
//! keeps. What `query()` gives is a `PermissionStatus`, an event target of
//! its own (`EventTargetImpl`'s `permission_status`), a new one each time.
//!
//! Most never change: machopo has nothing behind the name, or an answer that
//! is always the same. One of a permission the browser knows
//! (`site::PermissionName`) is on its execution context's lists: weakly, so
//! that a change finds it, and strongly while it has a `change` listener, so
//! that script may let go of it and still hear (Blink's
//! `PermissionStatusListener` observed by it, its pending activity).

use std::cell::Cell;

use elise::{Gc, GcObject, HeapVector, JsEdge, LocalExternal, Member, WeakMember};
use site::{PermissionName, PermissionState};

use crate::{Cx, EventTargetImpl, ExecutionContext, NameId, Navigator, TargetRef, names, sites};

#[derive(GcObject)]
pub struct Permissions {
    context: Member<ExecutionContext>,
    wrapper: JsEdge,
}

/// A `PermissionStatus`'s data: the name it was asked by, what it says, and
/// which of the browser's permissions it follows, if any.
#[derive(GcObject)]
pub struct PermissionStatusData {
    name: LocalExternal<&'static str>,
    state: LocalExternal<Cell<PermissionState>>,
    follows: LocalExternal<Option<PermissionName>>,
}

/// A `PermissionStatus` held weakly, on its context's list.
#[derive(GcObject)]
pub struct PermissionStatusRef {
    status: WeakMember<EventTargetImpl>,
}

/// An execution context's `PermissionStatus`es that may change.
#[derive(GcObject)]
pub struct PermissionStatuses {
    /// All, in the order they were made.
    all: Member<HeapVector<PermissionStatusRef>>,
    /// Those with a `change` listener.
    kept: Member<HeapVector<EventTargetImpl>>,
}

impl<'gc> Cx<'_, 'gc> {
    /// `navigator`'s `permissions`, the same each time.
    pub fn navigator_permissions(&self, navigator: Gc<'gc, Navigator>) -> Gc<'gc, Permissions> {
        if let Some(permissions) = navigator.permissions.get(self.gc) {
            return permissions;
        }
        let permissions = self.gc.alloc_in(
            &sites::OTHER,
            PermissionsInit {
                context: Some(self.navigator_context(navigator)),
                wrapper: (),
            },
        );
        navigator.permissions.set(self.gc, Some(permissions));
        permissions
    }

    /// The execution context of the realm `permissions` is of.
    pub fn permissions_context(
        &self,
        permissions: Gc<'gc, Permissions>,
    ) -> Gc<'gc, ExecutionContext> {
        permissions
            .context
            .get(self.gc)
            .expect("a navigator's execution context")
    }

    /// A new `PermissionStatus` of `context`'s for `name`, which says
    /// `state`, and follows the browser's permission `follows`.
    pub fn create_permission_status(
        &self,
        context: Gc<'gc, ExecutionContext>,
        name: &'static str,
        state: PermissionState,
        follows: Option<PermissionName>,
    ) -> Gc<'gc, EventTargetImpl> {
        let target = self.create_event_target();
        self.set_event_target_context(target, Some(context));
        let data = self.gc.alloc_in(
            &sites::OTHER,
            PermissionStatusDataInit {
                name: LocalExternal::new(name),
                state: LocalExternal::new(Cell::new(state)),
                follows: LocalExternal::new(follows),
            },
        );
        target.permission_status.set(self.gc, Some(data));
        if follows.is_some() {
            let statuses = match context.permission_statuses.get(self.gc) {
                Some(statuses) => statuses,
                None => {
                    let statuses = self.gc.alloc_in(
                        &sites::OTHER,
                        PermissionStatusesInit {
                            all: Some(HeapVector::new(self.gc, 1)),
                            kept: Some(HeapVector::new(self.gc, 1)),
                        },
                    );
                    context.permission_statuses.set(self.gc, Some(statuses));
                    statuses
                }
            };
            let all = statuses.all.get(self.gc).expect("its list");
            crate::intersection::prune(self, all, |entry: Gc<'gc, PermissionStatusRef>| {
                entry.status.get(self.gc).is_some()
            });
            let entry = self.gc.alloc_in(
                &sites::OTHER,
                PermissionStatusRefInit {
                    status: Some(target),
                },
            );
            all.push(self.gc, entry);
        }
        target
    }

    fn permission_status_data(
        &self,
        status: Gc<'gc, EventTargetImpl>,
    ) -> Gc<'gc, PermissionStatusData> {
        status
            .permission_status
            .get(self.gc)
            .expect("a PermissionStatus")
    }

    pub fn is_permission_status(&self, target: Gc<'gc, EventTargetImpl>) -> bool {
        target.permission_status.get(self.gc).is_some()
    }

    /// The name `status` was asked by.
    pub fn permission_status_name(&self, status: Gc<'gc, EventTargetImpl>) -> &'static str {
        self.permission_status_data(status).name.get()
    }

    pub fn permission_status_state(&self, status: Gc<'gc, EventTargetImpl>) -> PermissionState {
        self.permission_status_data(status).state.get().get()
    }

    /// The browser's permission `name` is `state` for `context` now: its
    /// `PermissionStatus`es say so, those that said another given back, in
    /// the order they were made.
    pub fn change_permission(
        &self,
        context: Gc<'gc, ExecutionContext>,
        name: PermissionName,
        state: PermissionState,
    ) -> Vec<Gc<'gc, EventTargetImpl>> {
        let Some(all) = context
            .permission_statuses
            .get(self.gc)
            .and_then(|statuses| statuses.all.get(self.gc))
        else {
            return Vec::new();
        };
        (0..all.len())
            .filter_map(|index| all.get(self.gc, index)?.status.get(self.gc))
            .filter(|&status| {
                let data = self.permission_status_data(status);
                *data.follows.get() == Some(name) && data.state.get().replace(state) != state
            })
            .collect()
    }

    /// A listener came to `target` or left it: a `PermissionStatus` that may
    /// change is kept while it has one of `change`.
    pub(crate) fn permission_status_listeners_changed(
        &self,
        target: TargetRef<'gc>,
        event_type: NameId,
    ) {
        if event_type != names::event::CHANGE {
            return;
        }
        let TargetRef::EventTarget(status) = target else {
            return;
        };
        let Some(data) = status.permission_status.get(self.gc) else {
            return;
        };
        if data.follows.get().is_none() {
            return;
        }
        let Some(kept) = self
            .target_context(target)
            .and_then(|context| context.permission_statuses.get(self.gc))
            .and_then(|statuses| statuses.kept.get(self.gc))
        else {
            return;
        };
        let keep = self.listeners(target).is_some_and(|listeners| {
            (0..listeners.len()).any(|index| {
                listeners
                    .get(self.gc, index)
                    .is_some_and(|listener| self.listener_type(listener) == names::event::CHANGE)
            })
        });
        let index = (0..kept.len()).find(|&index| {
            kept.get(self.gc, index)
                .is_some_and(|other| Gc::ptr_eq(other, status))
        });
        match (keep, index) {
            (true, None) => kept.push(self.gc, status),
            (false, Some(index)) => {
                kept.remove(self.gc, index);
            }
            _ => {}
        }
    }

    pub(crate) fn permissions_wrapper_edge(
        &self,
        permissions: Gc<'gc, Permissions>,
    ) -> &'gc JsEdge {
        &permissions.into_ref().wrapper
    }
}
