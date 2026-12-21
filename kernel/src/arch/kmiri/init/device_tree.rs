//! The device tree of the machine. KMiri lists the machine's devices one by
//! one (`device_entry`), all of them virtio-mmio; the kernel's virtio-mmio
//! driver finds its devices in a flattened device tree
//! (`driver/virtio/mmio.rs`), as natively on RISC-V. This writes such a tree:
//! the virtio-mmio nodes, and the interrupt controller their interrupt lines
//! are numbered for. Nothing else is in it.
use super::super::primitives::kern_miri_device_entry;

const SIZE: usize = 0x2000;

/// The tree. The kernel keeps `&'static` references to it.
#[repr(C, align(8))]
struct Tree([u8; SIZE]);
static mut TREE: Tree = Tree([0; SIZE]);

const HEADER_SIZE: usize = 40;
/// The memory reservation block: its terminating entry only.
const RESERVED_SIZE: usize = 16;

const FDT_BEGIN_NODE: u32 = 1;
const FDT_END_NODE: u32 = 2;
const FDT_PROP: u32 = 3;
const FDT_END: u32 = 9;

/// The property names; a property refers to its name by the offset in here.
const STRINGS: &[u8] = b"compatible\0reg\0interrupts\0interrupt-parent\0phandle\0\
#address-cells\0#size-cells\0#interrupt-cells\0interrupt-controller\0";

/// The phandle of the interrupt controller.
const CONTROLLER: u32 = 1;

struct Writer {
    pos: usize,
}

impl Writer {
    fn bytes(&mut self, bytes: &[u8]) {
        assert!(self.pos + bytes.len() <= SIZE, "too many devices");
        // SAFETY: in bounds, and the tree is only written here, once, before
        // anything reads it.
        unsafe {
            let tree = (&raw mut TREE).cast::<u8>();
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), tree.add(self.pos), bytes.len());
        }
        self.pos += bytes.len();
    }

    fn word(&mut self, value: u32) {
        self.bytes(&value.to_be_bytes());
    }

    fn pad(&mut self) {
        while self.pos % 4 != 0 {
            self.bytes(&[0]);
        }
    }

    fn begin_node(&mut self, name: core::fmt::Arguments<'_>) {
        self.word(FDT_BEGIN_NODE);
        core::fmt::write(self, name).unwrap();
        self.bytes(&[0]);
        self.pad();
    }

    fn end_node(&mut self) {
        self.word(FDT_END_NODE);
    }

    fn property(&mut self, name: &str, value: &[u8]) {
        let mut offset = 0;
        let mut names = STRINGS.split_inclusive(|byte| *byte == 0);
        loop {
            let entry = names.next().expect("a name in STRINGS");
            if &entry[..entry.len() - 1] == name.as_bytes() {
                break;
            }
            offset += entry.len();
        }
        self.word(FDT_PROP);
        self.word(value.len() as u32);
        self.word(offset as u32);
        self.bytes(value);
        self.pad();
    }

    fn property_u32(&mut self, name: &str, value: u32) {
        self.property(name, &value.to_be_bytes());
    }
}

impl core::fmt::Write for Writer {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        self.bytes(s.as_bytes());
        Ok(())
    }
}

/// Writes the tree and returns its address. Called once, at boot.
pub(super) fn build() -> *const u8 {
    let mut tree = Writer {
        pos: HEADER_SIZE + RESERVED_SIZE,
    };
    let structure = tree.pos;
    tree.begin_node(format_args!(""));
    tree.property_u32("#address-cells", 2);
    tree.property_u32("#size-cells", 2);

    tree.begin_node(format_args!("interrupt-controller"));
    tree.property("compatible", b"kmiri,interrupt-lines\0");
    tree.property("interrupt-controller", b"");
    tree.property_u32("#interrupt-cells", 1);
    tree.property_u32("phandle", CONTROLLER);
    tree.end_node();

    for index in 0.. {
        let (mut base, mut len, mut line, mut flags) = (0usize, 0usize, 0u32, 0u32);
        // SAFETY: the out pointers are valid for writes.
        if !unsafe { kern_miri_device_entry(index, &mut base, &mut len, &mut line, &mut flags) } {
            break;
        }
        // Bit 0: devices see memory through an address translation, which
        // DragonOS has no driver for.
        assert_eq!(flags & 1, 0, "DragonOS has no driver for DMA translation");
        tree.begin_node(format_args!("virtio_mmio@{base:x}"));
        tree.property("compatible", b"virtio,mmio\0");
        let mut reg = [0u8; 16];
        reg[..8].copy_from_slice(&(base as u64).to_be_bytes());
        reg[8..].copy_from_slice(&(len as u64).to_be_bytes());
        tree.property("reg", &reg);
        tree.property_u32("interrupt-parent", CONTROLLER);
        tree.property_u32("interrupts", line);
        tree.end_node();
    }

    tree.end_node();
    tree.word(FDT_END);
    let strings = tree.pos;
    tree.bytes(STRINGS);
    let total = tree.pos;

    tree.pos = 0;
    for word in [
        0xd00d_feed,                  // magic
        total as u32,                 // totalsize
        structure as u32,             // off_dt_struct
        strings as u32,               // off_dt_strings
        HEADER_SIZE as u32,           // off_mem_rsvmap
        17,                           // version
        16,                           // last_comp_version
        0,                            // boot_cpuid_phys
        STRINGS.len() as u32,         // size_dt_strings
        (strings - structure) as u32, // size_dt_struct
    ] {
        tree.word(word);
    }
    (&raw const TREE).cast()
}
