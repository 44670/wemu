/* SPDX-License-Identifier: Apache-2.0 */
OUTPUT_ARCH(arm)
ENTRY(wemu_aot_run)
MEMORY {
    CODE (rx) : ORIGIN = 0x27c00000, LENGTH = 256K
}
SECTIONS {
    .text : {
        KEEP(*(.text.wemu_aot_run))
        *(.text .text.*)
        *(.rodata .rodata.*)
        . = ALIGN(4);
    } > CODE
    .data : { *(.data .data.* .bss .bss.* COMMON) } > CODE
    ASSERT(SIZEOF(.data) == 0, "AOT code must not require writable static storage")
    ASSERT(wemu_aot_run == ORIGIN(CODE), "AOT entry must be the first ARM instruction")
    /DISCARD/ : { *(.ARM.exidx* .ARM.extab* .eh_frame* .comment) }
}
