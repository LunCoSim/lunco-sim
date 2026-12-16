// Verdicts of scripts/api/test_workspace_view_layout.py. The camera windows, graph windows and previews are the
// window World's: the driver reads them through the API, which waits for the window's answer, and passes them in.

fn workspace_view_layout_empty(cameras, graphs) {
    t_report([
        t_eq(cameras.len(), 0, "no camera windows remain"),
        t_eq(graphs.len(), 0, "no graph windows remain")
    ]);
}

fn workspace_view_layout_restored(cameras, graphs) {
    let camera_ready = false;
    for camera in cameras {
        if camera.source != () && camera.ready {
            camera_ready = true;
        }
    }
    let graph_restored = false;
    if graphs.len() == 1 {
        graph_restored = graphs[0].visible && graphs[0].width >= 320.0 && graphs[0].height >= 240.0;
    }
    t_report([
        t_eq(cameras.len(), 1, "one camera window restores"),
        t_true(camera_ready, "restored camera has its source and rendered feed"),
        t_eq(graphs.len(), 1, "one graph window restores"),
        t_true(graph_restored, "restored graph keeps visibility and dimensions")
    ]);
}

fn workspace_preview_restored(previews, doc, view, projected) {
    previews = previews.filter(|preview| preview.doc_id == doc);
    if previews.len() != 1 {
        t_report([t_true(false, "the saved document has one preview session")]);
        return;
    }
    let preview = previews[0];
    t_report([
        t_true(preview.views.len() == 1 && preview.views[0].view == view
            && preview.views[0].projection == "orthographic", "the saved preview keeps its view and camera settings"),
        t_true(preview.projection_ready == projected && (preview.stage_asset_id != ()) == projected,
            "the restored preview acquires a stage only when the tab is shown")
    ]);
}

fn workspace_view_layout(cameras, graphs) {
    if cameras.is_empty() {
        workspace_view_layout_empty(cameras, graphs);
    } else {
        workspace_view_layout_restored(cameras, graphs);
    }
}
