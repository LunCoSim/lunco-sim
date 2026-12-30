// A thread of a LunCoSim page: the page's own wasm module on the page's memory.
// `lunco-wasm-thread` starts it as a module worker and sends one message with
// the module, the memory and the address of the closure to run.

import { reportToPage } from './lunco-journal.js';

const fail = (error) => self.postMessage({ failed: String(error?.stack || error) });

// The page hears a worker's thrown errors by itself, but not its rejections.
self.addEventListener('unhandledrejection', (event) => fail(event.reason));

self.addEventListener('message', async ({ data }) => {
    try {
        reportToPage({ page: data.journal });
        const bundle = await import(data.bundle);
        await bundle.default({
            module_or_path: data.module,
            memory: data.memory,
            thread_stack_size: data.stackBytes,
        });
        bundle.lunco_thread_main(data.entry);
    } catch (error) {
        fail(error);
    }
}, { once: true });
