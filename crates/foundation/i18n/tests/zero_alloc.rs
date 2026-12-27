use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use i18n::{
    catalog::{I18n, StaticEntry},
    locale::Locale,
    t,
    template::{StaticTemplate, StaticTemplatePart},
    translate::Translate,
};

struct CountingAlloc;

static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);
static DEALLOCATIONS: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        DEALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

#[test]
fn static_lookup_and_inline_interpolation_perform_zero_heap_allocations_or_deallocations() {
    const EN_STATIC: &[StaticEntry] = &[
        StaticEntry {
            key: "inline.rtt",
            template: StaticTemplate::Interpolated {
                parts: &[
                    StaticTemplatePart::Param("ms"),
                    StaticTemplatePart::Literal(" ms"),
                ],
                min_len: 3,
            },
        },
        StaticEntry {
            key: "long.message",
            template: StaticTemplate::Static(
                "This is a compile-time static translation string exceeding 23 inline bytes",
            ),
        },
    ];
    const ZH_STATIC: &[StaticEntry] = &[
        StaticEntry {
            key: "inline.rtt",
            template: StaticTemplate::Interpolated {
                parts: &[
                    StaticTemplatePart::Param("ms"),
                    StaticTemplatePart::Literal(" ms"),
                ],
                min_len: 3,
            },
        },
        StaticEntry {
            key: "long.message",
            template: StaticTemplate::Static(
                "这是一段编译期静态生成的超长本地化文本内容超过二十三字节",
            ),
        },
    ];

    let static_catalog = Arc::new(I18n::from_static(EN_STATIC, ZH_STATIC));
    let static_translate = Translate::new(Arc::clone(&static_catalog), Locale::En);
    let static_warmup = t!(static_translate, "long.message");
    assert!(static_warmup.len() > 23);
    let inline_warmup = t!(static_translate, "inline.rtt", ms = 18);
    assert_eq!(inline_warmup.as_str(), "18 ms");
    assert!(!inline_warmup.is_heap_allocated());

    let allocs_before = ALLOCATIONS.load(Ordering::SeqCst);
    let deallocs_before = DEALLOCATIONS.load(Ordering::SeqCst);

    for i in 0..1000u32 {
        let text = t!(static_translate, "long.message");
        assert_eq!(text.as_str(), static_warmup.as_str());
        assert_eq!(
            static_translate.try_text("long.message").as_deref(),
            Some(static_warmup.as_str())
        );
        assert_eq!(
            static_catalog
                .format(Locale::En, "long.message", &[("unused", &42)])
                .as_str(),
            static_warmup.as_str()
        );
        let rtt = t!(static_translate, "inline.rtt", ms = i);
        assert!(!rtt.is_heap_allocated());
        let cloned = static_translate.clone();
        assert_eq!(cloned.locale(), Locale::En);
    }
    static_translate.set_locale(Locale::ZhCn);
    for i in 0..1000u32 {
        let text = t!(static_translate, "long.message");
        assert!(text.len() > 23);
        assert_eq!(
            static_catalog
                .try_text(Locale::ZhCn, "long.message")
                .as_deref(),
            Some(text.as_str())
        );
        let rtt = t!(static_translate, "inline.rtt", ms = i);
        assert!(!rtt.is_heap_allocated());
    }

    let allocs_after = ALLOCATIONS.load(Ordering::SeqCst);
    let deallocs_after = DEALLOCATIONS.load(Ordering::SeqCst);

    assert_eq!(
        allocs_after - allocs_before,
        0,
        "static catalog lookup and <=23B interpolation must perform zero heap allocations"
    );
    assert_eq!(
        deallocs_after - deallocs_before,
        0,
        "static catalog lookup and <=23B interpolation must perform zero heap deallocations"
    );
}
