/* The .data load image follows .text and .rodata in STM32WL flash. */
ASSERT(LOADADDR(.data) + SIZEOF(.data) <= 0x0803F800,
       "firmware overlaps the identity store")
