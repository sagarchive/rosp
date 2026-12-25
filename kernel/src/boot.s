// Entry with the MMU off, as the Linux arm64 boot protocol describes: x0 is the
// physical address of the device tree. Every phone bootloader and QEMU's
// `-kernel` can start this.
.equ DEVICE, 0x0060000000000401  // block: device memory, never executable
.equ NORMAL, 0x0040000000000705  // block: write-back, kernel only

.section .text.boot, "ax"
.global _start
_start:
    b       1f
    .long   0
    .quad   0                       // offset from the 2 MiB boundary
    .quad   __image_size
    .quad   0xa                     // little-endian, 4 KiB pages, anywhere in RAM
    .quad   0, 0, 0
    .ascii  "ARM\x64"
    .long   0
1:
    msr     daifset, #0xf
    mov     x20, x0
    // Some bootloaders put every kernel 512 KiB into RAM. Move up to the next
    // multiple of 2 MiB: last bytes first, as the two places may overlap.
    adrp    x1, _start
    tst     x1, #0x1fffff
    b.eq    3f
    add     x2, x1, #0x200, lsl #12
    and     x2, x2, #~0x1fffff
    adrp    x3, __bss_start
    sub     x3, x3, x1
    mov     x8, x2                  // the bootloader had no reason to keep
    ldr     x9, =__image_size       // this place out of the caches
    add     x9, x9, x2
    bl      flush
    add     x4, x1, x3
    add     x5, x2, x3
2:  ldp     x6, x7, [x4, #-16]!
    stp     x6, x7, [x5, #-16]!
    cmp     x4, x1
    b.hi    2b
    dsb     sy
    ic      iallu
    dsb     sy
    isb
    br      x2                      // starts over, now in the right place
3:
    // Run on the first core only.
    mrs     x1, mpidr_el1
    and     x1, x1, #0xff
    cbnz    x1, halt
    // The state of SCTLR_EL1 is unknown: set every bit, MMU and caches off.
    ldr     x1, =0x30d50818
    // Drop from EL2 if the firmware left us there.
    mrs     x2, CurrentEL
    cmp     x2, #(2 << 2)
    b.eq    2f
    msr     sctlr_el1, x1
    isb
    b       3f
2:  msr     sctlr_el1, x1
    mov     x1, #(1 << 31)          // EL1 is AArch64
    msr     hcr_el2, x1
    mov     x1, #3                  // EL1 may use the timers
    msr     cnthctl_el2, x1
    msr     cntvoff_el2, xzr
    mov     x1, #0x33ff             // no traps to EL2
    msr     cptr_el2, x1
    msr     hstr_el2, xzr
    msr     vttbr_el2, xzr
    mrs     x1, midr_el1
    msr     vpidr_el2, x1
    mrs     x1, mpidr_el1
    msr     vmpidr_el2, x1
    mrs     x1, id_aa64pfr0_el1     // GICv3: let EL1 use its registers
    ubfx    x1, x1, #24, #4
    cbz     x1, 4f
    mov     x1, #0xf
    msr     S3_4_C12_C9_5, x1       // ICC_SRE_EL2
    isb
    msr     S3_4_C12_C11_0, xzr     // ICH_HCR_EL2
4:  mov     x1, #0x3c5              // EL1h, interrupts masked
    msr     spsr_el2, x1
    adr     x1, 3f
    msr     elr_el2, x1
    eret
3:
    adrp    x8, __bss_start
    adrp    x9, __image_end
    bl      flush
    adrp    x1, __bss_start
    add     x1, x1, :lo12:__bss_start
    adrp    x2, __bss_end
    add     x2, x2, :lo12:__bss_end
1:  cmp     x1, x2
    b.hs    2f
    stp     xzr, xzr, [x1], #16
    b       1b
2:
    // The whole map starts as device memory, which the CPU never reads ahead
    // from: some RAM belongs to firmware, and touching it resets the phone.
    adrp    x0, boot_linear         // 1 GiB blocks: the first 64 GiB
    ldr     x3, =DEVICE
    mov     x5, #(1 << 30)
    mov     x4, #0
1:  str     x3, [x0, x4, lsl #3]
    add     x3, x3, x5
    add     x4, x4, #1
    cmp     x4, #64
    b.ne    1b

    adrp    x21, _start             // where this image is
    lsr     x5, x21, #30
    adrp    x1, boot_near           // 2 MiB blocks: the GiB around the image
    orr     x3, x1, #3
    str     x3, [x0, x5, lsl #3]
    ldr     x3, =DEVICE
    orr     x3, x3, x5, lsl #30
    mov     x4, #0
1:  str     x3, [x1, x4, lsl #3]
    add     x3, x3, #(1 << 21)
    add     x4, x4, #1
    cmp     x4, #512
    b.ne    1b

    adrp    x2, boot_image          // and the image itself, twice
    ldr     x3, =NORMAL
    orr     x3, x3, x21
    ubfx    x4, x21, #21, #9
    add     x1, x1, x4, lsl #3
    ldr     x4, =__image_size
1:  str     x3, [x1], #8
    str     x3, [x2], #8
    add     x3, x3, #(1 << 21)
    subs    x4, x4, #(1 << 21)
    b.hi    1b

    adrp    x1, boot_l0
    orr     x3, x0, #3
    str     x3, [x1]                // physical memory, at its own address and at mm::OFFSET
    adrp    x2, boot_image
    adrp    x3, boot_image_l1
    orr     x2, x2, #3
    str     x2, [x3]
    orr     x3, x3, #3
    str     x3, [x1, #(256 * 8)]    // mm::IMAGE

    // Those writes went past the caches: drop anything stale in them.
    dsb     sy
    adrp    x8, __bss_start
    adrp    x9, __image_end
    bl      flush

    ldr     x3, =0x44ff00           // 0 device, 1 write-back, 2 uncached
    msr     mair_el1, x3
    ldr     x3, =0x00000010b5103510 // 48-bit both halves, 4 KiB, 16-bit ASID
    mrs     x4, id_aa64mmfr0_el1
    and     x4, x4, #7
    mov     x5, #5                  // at most 48-bit physical addresses
    cmp     x4, x5
    csel    x4, x4, x5, lo
    bfi     x3, x4, #32, #3
    msr     tcr_el1, x3
    msr     ttbr0_el1, x1
    msr     ttbr1_el1, x1
    dsb     sy
    tlbi    vmalle1
    ic      iallu
    dsb     sy
    isb
    mrs     x3, sctlr_el1
    mov     x4, #0x1005             // MMU, data and instruction caches
    orr     x3, x3, x4
    msr     sctlr_el1, x3
    isb
    ldr     x3, =high
    br      x3
high:
    ldr     x3, =__stack_top
    mov     sp, x3
    ldr     x3, =vectors
    msr     vbar_el1, x3
    isb
    mov     x0, x20
    mov     x1, x21
    bl      kernel_main
    // Enter the first process.
    ldr     x3, =__stack_top
    mov     sp, x3
    sub     sp, sp, #288
    mov     x0, sp
    bl      kernel_start
    b       restore
halt:
    wfe
    b       halt

// Write back and forget what the caches hold from x8 to x9. Changes x8, x10
// and x11.
flush:
    mrs     x10, ctr_el0
    ubfx    x10, x10, #16, #4
    mov     x11, #4
    lsl     x10, x11, x10
1:  dc      civac, x8
    add     x8, x8, x10
    cmp     x8, x9
    b.lo    1b
    dsb     sy
    ret

.macro vector kind
    .balign 0x80
    sub     sp, sp, #288
    stp     x0, x1, [sp]
    mov     x1, #\kind
    b       save
.endm

.text
.balign 0x800
.global vectors
vectors:
    .irp kind, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15
    vector \kind
    .endr

save:
    stp     x2, x3, [sp, #16]
    stp     x4, x5, [sp, #32]
    stp     x6, x7, [sp, #48]
    stp     x8, x9, [sp, #64]
    stp     x10, x11, [sp, #80]
    stp     x12, x13, [sp, #96]
    stp     x14, x15, [sp, #112]
    stp     x16, x17, [sp, #128]
    stp     x18, x19, [sp, #144]
    stp     x20, x21, [sp, #160]
    stp     x22, x23, [sp, #176]
    stp     x24, x25, [sp, #192]
    stp     x26, x27, [sp, #208]
    stp     x28, x29, [sp, #224]
    mrs     x2, sp_el0
    stp     x30, x2, [sp, #240]
    mrs     x2, elr_el1
    mrs     x3, spsr_el1
    stp     x2, x3, [sp, #256]
    mrs     x2, tpidr_el0
    str     x2, [sp, #272]
    mov     x0, sp
    bl      trap
restore:
    ldr     x2, [sp, #272]
    msr     tpidr_el0, x2
    ldp     x2, x3, [sp, #256]
    msr     elr_el1, x2
    msr     spsr_el1, x3
    ldp     x30, x2, [sp, #240]
    msr     sp_el0, x2
    ldp     x0, x1, [sp]
    ldp     x2, x3, [sp, #16]
    ldp     x4, x5, [sp, #32]
    ldp     x6, x7, [sp, #48]
    ldp     x8, x9, [sp, #64]
    ldp     x10, x11, [sp, #80]
    ldp     x12, x13, [sp, #96]
    ldp     x14, x15, [sp, #112]
    ldp     x16, x17, [sp, #128]
    ldp     x18, x19, [sp, #144]
    ldp     x20, x21, [sp, #160]
    ldp     x22, x23, [sp, #176]
    ldp     x24, x25, [sp, #192]
    ldp     x26, x27, [sp, #208]
    ldp     x28, x29, [sp, #224]
    add     sp, sp, #288
    eret

.bss
.balign 4096
boot_l0: .skip 4096
boot_linear: .skip 4096
boot_near: .skip 4096
boot_image_l1: .skip 4096
boot_image: .skip 4096
