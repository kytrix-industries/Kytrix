use ui::canvas::CanvasCapability;

pub trait Sealed {}

impl Sealed for () {}
impl Sealed for CanvasCapability {}
