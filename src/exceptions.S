.section .text.exceptions, "ax"

.equ .Ltrap_frame_size, 800

.macro vector_entry handler
    b \handler
    .balign 0x80
.endm

.macro save_trap_fp
    stp q0, q1, [sp, #272]
    stp q2, q3, [sp, #304]
    stp q4, q5, [sp, #336]
    stp q6, q7, [sp, #368]
    stp q8, q9, [sp, #400]
    stp q10, q11, [sp, #432]
    stp q12, q13, [sp, #464]
    stp q14, q15, [sp, #496]
    stp q16, q17, [sp, #528]
    stp q18, q19, [sp, #560]
    stp q20, q21, [sp, #592]
    stp q22, q23, [sp, #624]
    stp q24, q25, [sp, #656]
    stp q26, q27, [sp, #688]
    stp q28, q29, [sp, #720]
    stp q30, q31, [sp, #752]
    mrs x9, fpsr
    mrs x10, fpcr
    str x9, [sp, #784]
    str x10, [sp, #792]
.endm

.macro restore_trap_fp
    ldr x9, [sp, #784]
    ldr x10, [sp, #792]
    msr fpsr, x9
    msr fpcr, x10
    ldp q0, q1, [sp, #272]
    ldp q2, q3, [sp, #304]
    ldp q4, q5, [sp, #336]
    ldp q6, q7, [sp, #368]
    ldp q8, q9, [sp, #400]
    ldp q10, q11, [sp, #432]
    ldp q12, q13, [sp, #464]
    ldp q14, q15, [sp, #496]
    ldp q16, q17, [sp, #528]
    ldp q18, q19, [sp, #560]
    ldp q20, q21, [sp, #592]
    ldp q22, q23, [sp, #624]
    ldp q24, q25, [sp, #656]
    ldp q26, q27, [sp, #688]
    ldp q28, q29, [sp, #720]
    ldp q30, q31, [sp, #752]
.endm

.macro save_trap_frame
    sub sp, sp, #.Ltrap_frame_size
    stp x0,  x1,  [sp, #0]
    stp x2,  x3,  [sp, #16]
    stp x4,  x5,  [sp, #32]
    stp x6,  x7,  [sp, #48]
    stp x8,  x9,  [sp, #64]
    stp x10, x11, [sp, #80]
    stp x12, x13, [sp, #96]
    stp x14, x15, [sp, #112]
    stp x16, x17, [sp, #128]
    stp x18, x19, [sp, #144]
    stp x20, x21, [sp, #160]
    stp x22, x23, [sp, #176]
    stp x24, x25, [sp, #192]
    stp x26, x27, [sp, #208]
    stp x28, x29, [sp, #224]
    mrs x9,  sp_el0
    stp x30, x9,  [sp, #240]
    mrs x9,  elr_el1
    mrs x10, spsr_el1
    stp x9,  x10, [sp, #256]
    save_trap_fp
.endm

.macro save_el0_frame
    sub sp, sp, #.Ltrap_frame_size
    stp x0,  x1,  [sp, #0]
    stp x2,  x3,  [sp, #16]
    stp x4,  x5,  [sp, #32]
    stp x6,  x7,  [sp, #48]
    stp x8,  x9,  [sp, #64]
    stp x10, x11, [sp, #80]
    stp x12, x13, [sp, #96]
    stp x14, x15, [sp, #112]
    stp x16, x17, [sp, #128]
    stp x18, x19, [sp, #144]
    stp x20, x21, [sp, #160]
    stp x22, x23, [sp, #176]
    stp x24, x25, [sp, #192]
    stp x26, x27, [sp, #208]
    stp x28, x29, [sp, #224]
    mrs x9,  elr_el1
    stp x30, x9,  [sp, #240]
    mrs x9,  spsr_el1
    mrs x10, sp_el0
    stp x9,  x10, [sp, #256]
    save_trap_fp
.endm

.macro unhandled_stub idx
unhandled_vec_\idx:
    save_trap_frame
    mov x0, sp
    mov x1, #\idx
    bl handle_unhandled_exception
    b exception_return
.endm

.balign 0x800
.global exception_vector_table
exception_vector_table:
    vector_entry unhandled_vec_0
    vector_entry unhandled_vec_1
    vector_entry unhandled_vec_2
    vector_entry unhandled_vec_3

    vector_entry el1h_sync
    vector_entry el1h_irq
    vector_entry unhandled_vec_6
    vector_entry unhandled_vec_7

    vector_entry el0_sync
    vector_entry el0_irq
    vector_entry unhandled_vec_10
    vector_entry unhandled_vec_11

    vector_entry unhandled_vec_12
    vector_entry unhandled_vec_13
    vector_entry unhandled_vec_14
    vector_entry unhandled_vec_15

el1h_sync:
    save_trap_frame
    mov x0, sp
    bl handle_sync_exception
    b exception_return

el1h_irq:
    save_trap_frame
    mov x0, sp
    bl handle_irq_exception
    b exception_return

el0_sync:
    save_el0_frame
    mov x0, sp
    bl handle_el0_sync
    b el0_return

el0_irq:
    save_el0_frame
    mov x0, sp
    bl handle_irq_exception
    b el0_return

unhandled_stub 0
unhandled_stub 1
unhandled_stub 2
unhandled_stub 3
unhandled_stub 6
unhandled_stub 7
unhandled_stub 10
unhandled_stub 11
unhandled_stub 12
unhandled_stub 13
unhandled_stub 14
unhandled_stub 15

exception_return:
    restore_trap_fp
    ldp x9,  x10, [sp, #256]
    msr elr_el1, x9
    msr spsr_el1, x10
    ldp x30, x9,  [sp, #240]
    msr sp_el0, x9
    ldp x28, x29, [sp, #224]
    ldp x26, x27, [sp, #208]
    ldp x24, x25, [sp, #192]
    ldp x22, x23, [sp, #176]
    ldp x20, x21, [sp, #160]
    ldp x18, x19, [sp, #144]
    ldp x16, x17, [sp, #128]
    ldp x14, x15, [sp, #112]
    ldp x12, x13, [sp, #96]
    ldp x10, x11, [sp, #80]
    ldp x8,  x9,  [sp, #64]
    ldp x6,  x7,  [sp, #48]
    ldp x4,  x5,  [sp, #32]
    ldp x2,  x3,  [sp, #16]
    ldp x0,  x1,  [sp, #0]
    add sp, sp, #.Ltrap_frame_size
    eret

el0_return:
    restore_trap_fp
    ldp x9,  x10, [sp, #256]
    msr spsr_el1, x9
    msr sp_el0, x10
    ldp x30, x9,  [sp, #240]
    msr elr_el1, x9
    ldp x28, x29, [sp, #224]
    ldp x26, x27, [sp, #208]
    ldp x24, x25, [sp, #192]
    ldp x22, x23, [sp, #176]
    ldp x20, x21, [sp, #160]
    ldp x18, x19, [sp, #144]
    ldp x16, x17, [sp, #128]
    ldp x14, x15, [sp, #112]
    ldp x12, x13, [sp, #96]
    ldp x10, x11, [sp, #80]
    ldp x8,  x9,  [sp, #64]
    ldp x6,  x7,  [sp, #48]
    ldp x4,  x5,  [sp, #32]
    ldp x2,  x3,  [sp, #16]
    ldp x0,  x1,  [sp, #0]
    add sp, sp, #.Ltrap_frame_size
    eret
.global enter_el0
.type enter_el0, %function
enter_el0:
    msr daifset, #2
    isb
    msr sp_el0, x1
    msr elr_el1, x0
    msr spsr_el1, xzr // EL0t, DAIF unmasked
    msr fpsr, xzr
    msr fpcr, xzr
    movi v0.16b, #0
    movi v1.16b, #0
    movi v2.16b, #0
    movi v3.16b, #0
    movi v4.16b, #0
    movi v5.16b, #0
    movi v6.16b, #0
    movi v7.16b, #0
    movi v8.16b, #0
    movi v9.16b, #0
    movi v10.16b, #0
    movi v11.16b, #0
    movi v12.16b, #0
    movi v13.16b, #0
    movi v14.16b, #0
    movi v15.16b, #0
    movi v16.16b, #0
    movi v17.16b, #0
    movi v18.16b, #0
    movi v19.16b, #0
    movi v20.16b, #0
    movi v21.16b, #0
    movi v22.16b, #0
    movi v23.16b, #0
    movi v24.16b, #0
    movi v25.16b, #0
    movi v26.16b, #0
    movi v27.16b, #0
    movi v28.16b, #0
    movi v29.16b, #0
    movi v30.16b, #0
    movi v31.16b, #0
    mov x0, x2
    mov x1, x3
    mov x2, xzr
    mov x3, xzr
    mov x4, xzr
    mov x5, xzr
    mov x6, xzr
    mov x7, xzr
    mov x8, xzr
    mov x9, xzr
    mov x10, xzr
    mov x11, xzr
    mov x12, xzr
    mov x13, xzr
    mov x14, xzr
    mov x15, xzr
    mov x16, xzr
    mov x17, xzr
    mov x18, xzr
    mov x19, xzr
    mov x20, xzr
    mov x21, xzr
    mov x22, xzr
    mov x23, xzr
    mov x24, xzr
    mov x25, xzr
    mov x26, xzr
    mov x27, xzr
    mov x28, xzr
    mov x29, xzr
    mov x30, xzr
    eret
.size enter_el0, . - enter_el0
