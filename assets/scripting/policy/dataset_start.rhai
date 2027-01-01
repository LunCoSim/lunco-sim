// Datasets whose work starts without a user request. The host lists those that
// nothing has worked on yet; a failed or cancelled one waits for the user.
fn dataset_start(datasets) {
    let start = [];
    for dataset in datasets {
        // The files are on this computer, so only the preparation is left.
        if dataset.downloaded { start.push(dataset.id); continue; }
        // The scene cannot run without the file, or its declaration asks for it. A
        // file without a checksum starts only by hand; the host refuses it here too.
        if (dataset.required_for_scene || dataset.auto) && dataset.verifiable {
            start.push(dataset.id);
        }
    }
    start
}
