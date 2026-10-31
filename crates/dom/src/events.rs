//! DOM Event propagation, listener registry, and Window/Node target path resolution.

use crate::tree::{DocumentTree, DomError, NodeId};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EventTargetId {
    Window,
    Node(NodeId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum EventPhase {
    None = 0,
    Capturing = 1,
    AtTarget = 2,
    Bubbling = 3,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ListenerOptions {
    pub capture: bool,
    pub once: bool,
    pub passive: bool,
}

#[derive(Clone, Debug)]
pub struct BrowserEvent {
    pub type_name: String,
    pub initialized: bool,
    pub bubbles: bool,
    pub cancelable: bool,
    pub composed: bool,
    pub detail: Option<String>,
    pub target: Option<EventTargetId>,
    pub current_target: Option<EventTargetId>,
    pub event_phase: EventPhase,
    pub path: Vec<EventTargetId>,
    pub dispatching: bool,
    pub canceled: bool,
    pub stopped: bool,
    pub immediate_stopped: bool,
    pub passive: bool,
    pub is_trusted: bool,
}

impl BrowserEvent {
    pub fn new(
        type_name: &str,
        bubbles: bool,
        cancelable: bool,
        composed: bool,
    ) -> Result<Self, DomError> {
        if type_name.len() > 256 {
            return Err(DomError::InvalidInput(
                "Invalid event type: exceeds 256 bytes".to_owned(),
            ));
        }
        Ok(Self {
            type_name: type_name.to_owned(),
            initialized: true,
            bubbles,
            cancelable,
            composed,
            detail: None,
            target: None,
            current_target: None,
            event_phase: EventPhase::None,
            path: Vec::new(),
            dispatching: false,
            canceled: false,
            stopped: false,
            immediate_stopped: false,
            passive: false,
            is_trusted: false,
        })
    }

    pub fn stop_propagation(&mut self) {
        self.stopped = true;
    }

    pub fn stop_immediate_propagation(&mut self) {
        self.stopped = true;
        self.immediate_stopped = true;
    }

    pub fn prevent_default(&mut self) {
        if self.cancelable && !self.passive {
            self.canceled = true;
        }
    }

    pub fn default_prevented(&self) -> bool {
        self.canceled
    }

    pub fn composed_path(&self) -> &[EventTargetId] {
        if self.dispatching { &self.path } else { &[] }
    }

    pub fn init_event(
        &mut self,
        type_name: &str,
        bubbles: bool,
        cancelable: bool,
    ) -> Result<(), DomError> {
        if type_name.len() > 256 {
            return Err(DomError::InvalidInput(
                "Invalid event type: exceeds 256 bytes".to_owned(),
            ));
        }
        if self.dispatching {
            return Ok(());
        }
        self.initialized = true;
        self.type_name = type_name.to_owned();
        self.bubbles = bubbles;
        self.cancelable = cancelable;
        self.canceled = false;
        self.stopped = false;
        self.immediate_stopped = false;
        self.target = None;
        self.current_target = None;
        self.event_phase = EventPhase::None;
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub struct RegisteredListener {
    pub id: u64,
    pub target: EventTargetId,
    pub type_name: String,
    pub callback_key: u64,
    pub options: ListenerOptions,
}

pub struct DocumentEvents {
    has_window: bool,
    max_listeners: usize,
    next_listener_id: u64,
    listeners: HashMap<EventTargetId, Vec<RegisteredListener>>,
    total_listeners: usize,
    closed: bool,
}

impl DocumentEvents {
    pub fn new(has_window: bool, max_listeners: usize) -> Self {
        Self {
            has_window,
            max_listeners: max_listeners.max(1),
            next_listener_id: 1,
            listeners: HashMap::new(),
            total_listeners: 0,
            closed: false,
        }
    }

    pub fn has_window(&self) -> bool {
        self.has_window
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    pub fn listener_count(&self) -> usize {
        if self.closed { 0 } else { self.total_listeners }
    }

    pub fn close(&mut self) {
        self.closed = true;
        self.listeners.clear();
        self.total_listeners = 0;
    }

    fn validate_target(&self, tree: &DocumentTree, target: EventTargetId) -> Result<(), DomError> {
        if self.closed || tree.is_closed() {
            return Err(DomError::Closed);
        }
        match target {
            EventTargetId::Window => {
                if !self.has_window {
                    return Err(DomError::InvalidInput(
                        "Window event target is not enabled".to_owned(),
                    ));
                }
                Ok(())
            }
            EventTargetId::Node(node_id) => {
                tree.get(node_id)?;
                Ok(())
            }
        }
    }

    /// Register an event listener identified by `callback_key`.
    /// Returns `Ok(Some(listener_id))` if newly registered, or `Ok(None)` if duplicate `(target, type_name, callback_key, capture)`.
    pub fn add_event_listener(
        &mut self,
        tree: &DocumentTree,
        target: EventTargetId,
        type_name: &str,
        callback_key: u64,
        options: ListenerOptions,
    ) -> Result<Option<u64>, DomError> {
        self.validate_target(tree, target)?;
        if type_name.is_empty() || type_name.len() > 256 {
            return Err(DomError::InvalidInput("Invalid event type".to_owned()));
        }
        let list = self.listeners.entry(target).or_default();
        if list.iter().any(|entry| {
            entry.type_name == type_name
                && entry.callback_key == callback_key
                && entry.options.capture == options.capture
        }) {
            return Ok(None);
        }
        if self.total_listeners + 1 > self.max_listeners {
            return Err(DomError::ResourceLimit(
                "Event listener limit exceeded".to_owned(),
            ));
        }
        let id = self.next_listener_id;
        self.next_listener_id += 1;
        list.push(RegisteredListener {
            id,
            target,
            type_name: type_name.to_owned(),
            callback_key,
            options,
        });
        self.total_listeners += 1;
        Ok(Some(id))
    }

    pub fn remove_event_listener(
        &mut self,
        target: EventTargetId,
        type_name: &str,
        callback_key: u64,
        capture: bool,
    ) -> Option<u64> {
        if self.closed {
            return None;
        }
        let list = self.listeners.get_mut(&target)?;
        if let Some(pos) = list.iter().position(|entry| {
            entry.type_name == type_name
                && entry.callback_key == callback_key
                && entry.options.capture == capture
        }) {
            let removed = list.remove(pos);
            self.total_listeners = self.total_listeners.saturating_sub(1);
            Some(removed.id)
        } else {
            None
        }
    }

    pub fn remove_listener_by_id(&mut self, target: EventTargetId, listener_id: u64) -> bool {
        if self.closed {
            return false;
        }
        let Some(list) = self.listeners.get_mut(&target) else {
            return false;
        };
        if let Some(pos) = list.iter().position(|entry| entry.id == listener_id) {
            list.remove(pos);
            self.total_listeners = self.total_listeners.saturating_sub(1);
            true
        } else {
            false
        }
    }

    pub fn compute_path(
        &self,
        tree: &DocumentTree,
        target: EventTargetId,
        event_type: &str,
    ) -> Result<Vec<EventTargetId>, DomError> {
        self.validate_target(tree, target)?;
        match target {
            EventTargetId::Window => Ok(vec![EventTargetId::Window]),
            EventTargetId::Node(mut cur) => {
                let mut path = vec![EventTargetId::Node(cur)];
                while let Some(parent) = tree.parent_of(cur)? {
                    path.push(EventTargetId::Node(parent));
                    cur = parent;
                }
                let is_connected_to_doc = cur == tree.root();
                let is_doc_load =
                    event_type == "load" && target == EventTargetId::Node(tree.root());
                if self.has_window && is_connected_to_doc && !is_doc_load {
                    path.push(EventTargetId::Window);
                }
                Ok(path)
            }
        }
    }

    /// Visit the target in both passes, even for a non-bubbling event. The
    /// listener filter differs there, but callbacks see AtTarget in both.
    pub fn dispatch_steps(
        path: &[EventTargetId],
        bubbles: bool,
    ) -> impl Iterator<Item = (EventTargetId, EventPhase, EventPhase)> + '_ {
        let outward = if bubbles { path.len() } else { 1 };
        path.iter()
            .rev()
            .map(|id| (id, EventPhase::Capturing))
            .chain(
                path.iter()
                    .take(outward)
                    .map(|id| (id, EventPhase::Bubbling)),
            )
            .map(|(&id, pass)| {
                let phase = if id == path[0] {
                    EventPhase::AtTarget
                } else {
                    pass
                };
                (id, pass, phase)
            })
    }

    pub fn matching_listeners<'a>(
        &'a self,
        target: EventTargetId,
        event_type: &'a str,
        phase: EventPhase,
    ) -> impl Iterator<Item = &'a RegisteredListener> {
        self.listeners
            .get(&target)
            .into_iter()
            .flatten()
            .filter(move |entry| {
                entry.type_name == event_type
                    && match phase {
                        EventPhase::Capturing => entry.options.capture,
                        EventPhase::Bubbling => !entry.options.capture,
                        EventPhase::AtTarget => true,
                        EventPhase::None => false,
                    }
            })
    }

    pub fn snapshot_listeners(
        &self,
        target: EventTargetId,
        event_type: &str,
        phase: EventPhase,
    ) -> Vec<RegisteredListener> {
        self.matching_listeners(target, event_type, phase)
            .cloned()
            .collect()
    }

    pub fn is_listener_active(&self, target: EventTargetId, listener_id: u64) -> bool {
        !self.closed
            && self
                .listeners
                .get(&target)
                .is_some_and(|list| list.iter().any(|e| e.id == listener_id))
    }

    /// Dispatch `event` at `target`, invoking `invoke(listener, &mut event)` for each active listener.
    /// Returns `Ok(!event.default_prevented())`.
    pub fn dispatch_with<F, E>(
        &mut self,
        tree: &DocumentTree,
        target: EventTargetId,
        event: &mut BrowserEvent,
        mut invoke: F,
    ) -> Result<bool, E>
    where
        F: FnMut(&RegisteredListener, &mut BrowserEvent) -> Result<(), E>,
        E: From<DomError>,
    {
        if !event.initialized || event.type_name.is_empty() {
            return Err(DomError::InvalidInput("Event is not initialized".to_owned()).into());
        }
        if event.dispatching {
            return Err(
                DomError::InvalidInput("Event is already being dispatched".to_owned()).into(),
            );
        }
        let path = self.compute_path(tree, target, &event.type_name)?;
        event.target = Some(target);
        event.path = path.clone();
        event.dispatching = true;

        let mut dispatch_result: Result<(), E> = Ok(());
        'outer: for (step_target, pass, phase) in Self::dispatch_steps(&path, event.bubbles) {
            if event.stopped {
                break;
            }
            if self.closed || tree.is_closed() {
                dispatch_result = Err(DomError::Closed.into());
                break;
            }
            event.current_target = Some(step_target);
            event.event_phase = phase;
            let snapshot = self.snapshot_listeners(step_target, &event.type_name, pass);
            for listener in snapshot {
                if event.immediate_stopped {
                    break;
                }
                if !self.is_listener_active(step_target, listener.id) {
                    continue;
                }
                if listener.options.once {
                    self.remove_listener_by_id(step_target, listener.id);
                }
                event.passive = listener.options.passive;
                let res = invoke(&listener, event);
                event.passive = false;
                if let Err(err) = res {
                    dispatch_result = Err(err);
                    break 'outer;
                }
            }
        }

        event.dispatching = false;
        event.stopped = false;
        event.immediate_stopped = false;
        event.event_phase = EventPhase::None;
        event.current_target = None;
        event.path.clear();

        dispatch_result?;
        Ok(!event.default_prevented())
    }
}
