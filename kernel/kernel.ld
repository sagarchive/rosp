/* Linked in the high half; loaded at 0x40200000. */
OFFSET = 0xFFFF000000000000;
ENTRY(_start_physical)
_start_physical = _start - OFFSET;

PHDRS {
    text PT_LOAD FLAGS(5);
    rodata PT_LOAD FLAGS(4);
    data PT_LOAD FLAGS(6);
}

SECTIONS {
    . = OFFSET + 0x40200000;
    __image_start = .;
    .text : AT(ADDR(.text) - OFFSET) { *(.text.boot) *(.text .text.*) } :text
    . = ALIGN(4096);
    __text_end = .;
    .rodata : AT(ADDR(.rodata) - OFFSET) { *(.rodata .rodata.*) } :rodata
    . = ALIGN(4096);
    __rodata_end = .;
    .data : AT(ADDR(.data) - OFFSET) { *(.data .data.*) } :data
    .bss (NOLOAD) : AT(ADDR(.bss) - OFFSET) {
        . = ALIGN(16);
        __bss_start = .;
        *(.bss .bss.*) *(COMMON)
        . = ALIGN(16);
        __bss_end = .;
        /* An unmapped page below the stack turns an overflow into a fault. */
        . = ALIGN(4096);
        __guard = .;
        . += 4096;
        . += 0x20000;
        __stack_top = .;
    } :data
    . = ALIGN(4096);
    __image_end = .;
    /DISCARD/ : { *(.eh_frame*) *(.comment) *(.note*) }
}
