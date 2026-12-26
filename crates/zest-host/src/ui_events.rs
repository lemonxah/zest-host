use std::sync::Arc;

#[derive(Debug, Clone, PartialEq)]
pub enum UiEvent {
    Opened {
        instance_id: u64,
    },
    Closed {
        instance_id: u64,
    },
    Failed {
        instance_id: u64,
        message: String,
    },
    ParameterSet {
        instance_id: u64,
        port_index: usize,
        value: f32,
    },
}

#[derive(Clone)]
pub struct UiEvents(Arc<dyn Fn(UiEvent) + Send + Sync>);

impl UiEvents {
    pub fn new(handler: impl Fn(UiEvent) + Send + Sync + 'static) -> Self {
        Self(Arc::new(handler))
    }

    pub fn channel() -> (Self, std::sync::mpsc::Receiver<UiEvent>) {
        let (tx, rx) = std::sync::mpsc::channel();
        (Self::new(move |event| drop(tx.send(event))), rx)
    }

    pub fn send(&self, event: UiEvent) {
        (self.0)(event);
    }
}
