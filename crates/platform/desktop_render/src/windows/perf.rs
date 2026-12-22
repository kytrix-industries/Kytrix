use std::{
    hint::black_box,
    sync::Arc,
    time::{Duration, Instant},
};

use windows::Win32::{Foundation::HWND, Graphics::Direct3D12::ID3D12PipelineState};

use crate::{
    capacity::BackendMode,
    windows::{
        device::acquire_shared_context,
        memory::{DescriptorTable, GpuMemoryTracker},
        pipeline::{PSO_COUNT, serialize_psos_to_library, try_load_psos_from_library},
        swapchain::{D3d12Presenter, DCompSwapChainPresenter},
    },
};

pub fn bench_pso_library_load_all_us(iters: usize) -> f64 {
    let ctx = acquire_shared_context(BackendMode::Auto).expect("d3d12 ctx");
    ctx.psos.wait_all_ready().expect("psos ready");
    let pso_refs: [&ID3D12PipelineState; PSO_COUNT] =
        std::array::from_fn(|i| ctx.psos.try_get(i).expect("pso"));
    let payload = serialize_psos_to_library(&ctx.device, &pso_refs)
        .expect("d3d12 device supports pipeline library");
    let _ = try_load_psos_from_library(&ctx.device, &ctx.root_sig, &payload);
    let n = iters.max(1);
    let mut samples: Vec<Duration> = Vec::with_capacity(n);
    for _ in 0..n {
        let t0 = Instant::now();
        let loaded =
            try_load_psos_from_library(&ctx.device, &ctx.root_sig, &payload).expect("load psos");
        black_box(loaded.len());
        samples.push(t0.elapsed());
    }
    samples.sort();
    samples[samples.len() / 2].as_secs_f64() * 1_000_000.0
}

pub fn bench_win32_frosted_resize_within_cap_us(iters: usize) -> f64 {
    let ctx = acquire_shared_context(BackendMode::Auto).expect("d3d12 ctx");
    let tracker = Arc::new(GpuMemoryTracker::default());
    let mut descriptors = DescriptorTable::new(&ctx.device).expect("descriptors");
    let mut pres = DCompSwapChainPresenter::new(
        &ctx,
        &tracker,
        &mut descriptors,
        HWND::default(),
        400,
        300,
        Some(Arc::new(|_| Ok(()))),
    )
    .expect("frosted swapchain");
    let _ = pres
        .resize(&ctx.device, &descriptors, 420, 310)
        .expect("warm");
    let n = iters.max(1);
    let mut samples: Vec<Duration> = Vec::with_capacity(n);
    for _ in 0..n {
        let t0 = Instant::now();
        for step in 0..50u32 {
            let w = 400 + (step % 10) * 10;
            let h = 300 + (step % 10) * 15;
            let changed = pres
                .resize(&ctx.device, &descriptors, w, h)
                .expect("within-cap resize");
            black_box(changed);
        }
        samples.push(t0.elapsed());
    }
    assert_eq!(pres.resize_buffers_count(), 0);
    assert_eq!(pres.swapchain_recreate_count(), 0);
    samples.sort();
    samples[samples.len() / 2].as_secs_f64() * 1_000_000.0
}
