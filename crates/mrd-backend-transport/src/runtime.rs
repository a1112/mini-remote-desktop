use mrd_transport_api::TransportFuture;
use std::{
    future::Future,
    pin::Pin,
    sync::OnceLock,
    task::{Context, Poll},
};
use tokio::runtime::{Builder, Runtime};

pub fn runtime() -> Result<&'static Runtime, String> {
    static RUNTIME: OnceLock<Result<Runtime, String>> = OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            let _ = rustls::crypto::ring::default_provider().install_default();
            Builder::new_multi_thread()
                .enable_all()
                .worker_threads(2)
                .thread_name("mrd-transport")
                .build()
                .map_err(|error| format!("start transport runtime: {error}"))
        })
        .as_ref()
        .map_err(Clone::clone)
}

pub trait RuntimeContext {
    fn run<T>(&self, call: impl FnOnce() -> T) -> T;
    fn wrap<'a, T>(
        &'static self,
        future: impl Future<Output = T> + Send + 'a,
    ) -> TransportFuture<'a, T>;
}
impl RuntimeContext for Runtime {
    fn run<T>(&self, call: impl FnOnce() -> T) -> T {
        let _guard = self.enter();
        call()
    }

    fn wrap<'a, T>(
        &'static self,
        future: impl Future<Output = T> + Send + 'a,
    ) -> TransportFuture<'a, T> {
        Box::pin(EnteredFuture {
            runtime: self,
            inner: Some(Box::pin(future)),
        })
    }
}

/// Transport futures are polled by the host while Tokio network resources and
/// detached tasks belong to this image's runtime. There is no spawned bridge task,
/// so dropping an operation still runs its cancellation guards immediately.
struct EnteredFuture<F> {
    runtime: &'static Runtime,
    inner: Option<Pin<Box<F>>>,
}

impl<F: Future> Future for EnteredFuture<F> {
    type Output = F::Output;

    fn poll(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        this.runtime.run(|| {
            this.inner
                .as_mut()
                .expect("live transport future")
                .as_mut()
                .poll(context)
        })
    }
}
impl<F> Drop for EnteredFuture<F> {
    fn drop(&mut self) {
        self.runtime.run(|| drop(self.inner.take()));
    }
}
