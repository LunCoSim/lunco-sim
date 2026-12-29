//! Threads of a browser page.
//!
//! A module that is built with the wasm `atomics` feature has a memory that Web
//! Workers can share. [`spawn`] starts a worker that runs a closure of this
//! module on this memory, as `std::thread::spawn` does on a desktop: channels,
//! locks and `Arc`s cross between the page and the thread.
//!
//! Three things differ from a desktop thread:
//!
//! - **The page never sleeps.** A browser forbids the page to wait for another
//!   thread. `page_thread_waits`, which runs on the linked module, sends every
//!   wait of the module through `lunco_thread_wait32`: a thread sleeps there,
//!   and the page looks again at once. Locks between the page and a thread are
//!   therefore held for a short time only.
//! - **A thread serves events.** Fetches, sockets and the answers of other
//!   workers arrive only while the thread is in its event loop. A long-running
//!   closure is a future that calls [`pause`] between two pieces of work.
//! - **JavaScript objects stay where they were made.** What only the page has
//!   (its address, its storage) is given to the thread at its start or used
//!   through [`run_on_page`].
//!
//! Modules without shared memory use [`page_url`], [`processor_count`] and
//! [`run_on_page`] on their only thread.
#![cfg(target_arch = "wasm32")]
#![cfg_attr(target_feature = "atomics", feature(stdarch_wasm_atomic_wait))]

mod page;
#[cfg(target_feature = "atomics")]
mod thread;
#[cfg(target_feature = "atomics")]
mod wait;

pub use page::{is_page, page_url, processor_count, run_on_page};
#[cfg(target_feature = "atomics")]
pub use thread::{Thread, pause, spawn};
