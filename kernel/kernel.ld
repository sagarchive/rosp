/* Linked in the high half and loaded at any multiple of 2 MiB; see boot.s. */
ENTRY(_start)

PHDRS {
    text PT_LOAD FLAGS(5);
    rodata PT_LOAD FLAGS(4);
    data PT_LOAD FLAGS(6);
}

SECTIONS {
    . = 0xFFFF800000000000;
    __image_start = .;
    .text : { *(.text.boot) *(.text .text.*) } :text
    . = ALIGN(4096);
    __text_end = .;
    .rodata : { *(.rodata .rodata.*) } :rodata
    . = ALIGN(4096);
    __rodata_end = .;
    .data : { *(.data .data.*) } :data
    .bss (NOLOAD) : ALIGN(4096) {
        __bss_start = .;
        *(.bss .bss.*) *(COMMON)
        . = ALIGN(16);
        __bss_end = .;
        /* Not cleared: memory for reading the device tree. */
        . = ALIGN(4096);
        __early_heap = .;
        . += 0x400000;
        __early_heap_end = .;
        /* An unmapped page below the stack turns an overflow into a fault. */
        __guard = .;
        . += 4096;
        . += 0x20000;
        __stack_top = .;
    } :data
    . = ALIGN(4096);
    __image_end = .;
    __image_size = __image_end - __image_start;
    /DISCARD/ : { *(.eh_frame*) *(.comment) *(.note*) }
}
