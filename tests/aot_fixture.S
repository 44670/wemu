# SPDX-License-Identifier: Apache-2.0
# A standalone PE32 loop with two call forms, a cold branch and
# an interpreter-only x87 reset. The helper has no conventional frame prologue.
.text
.globl _start
_start:
    mov $1, %eax
    mov $5, %ecx
    call sum
    mov $twice, %edx
    call *%edx
    cmp $32, %eax
    jne cold
divide:
    mov $3, %ecx
    xor %edx, %edx
    div %ecx
    fninit
    cdq
    jmp integer
# The ABI tests can redirect one store into the already executed
# loop head. Padding leaves space for the surrounding probe writes.
.p2align 6, 0xcc
sum:
    add %ecx, %eax
    jmp stores
stores:
    mov %al, -4(%esp)
    mov %ax, -28(%esp)
    mov %eax, -52(%esp)
    loop sum
    ret
twice:
    shl $1, %eax
    jmp to_return
    int3
to_return:
    mov $success, %edx
    jmp *%edx
success:
    ret
cold:
    mov $0xdead, %eax
    int3
.p2align 4, 0xcc
unused:
    push %ebp
    mov %esp, %ebp
    pop %ebp
    ret

# The x87 reset splits two compiled runs. Its following JMP enters at a
# known register pattern for direct ABI fault checks on every target.
integer:
    mov $0x13579bdf, %ebx
    idiv %ecx
    jmp narrow
narrow:
    mov $0x5566011b, %eax
    mov $29, %ecx
    div %cl
    mov $-1234, %ax
    mov $13, %cl
    idiv %cl
    mov $40001, %eax
    xor %edx, %edx
    mov $17, %ecx
    div %cx
    mov $-123456, %eax
    mov $-2, %edx
    idiv %cx
    xor %edx, %edx
    push $17
    divl (%esp)
    mov $-57, %eax
    cdq
    idivl (%esp)
    pop %esi
    jmp bits
bits:
    imul $9, %esi, %ebp
    mul %esi
    bswap %ebp
    bsf %ebp, %edx
    bsr %ebp, %ecx
    bt %edx, %ebp
    cmovc %ebp, %eax
    bts $3, %ebx
    btr %ecx, %ebx
    btc $4, %ebx
    shld $5, %ebp, %ebx
    shrd %cl, %ebp, %ebx
    cmc
    setc %al
    lahf
    sahf
    push %eax
    lock xadd %ebx, (%esp)
    lock cmpxchg %ebx, (%esp)
    pop %ebp
    jmp strings
strings:
    sub $32, %esp
    mov %esp, %edi
    mov $0x44112233, %eax
    cld
    mov $4, %ecx
    rep stosl
    mov %esp, %esi
    mov $4, %ecx
    rep movsl
    mov %esp, %ebx
    xor %eax, %eax
    xlat
    mov %eax, %esi
    mov 16(%esp), %edi
    add $32, %esp
    rdtsc
    cpuid
    mov $10, %eax
    jmp flags
flags:
    # Leave the string probe and its sentinel intact during PUSHFD.
    lea -40(%esp), %esp
    mov $0, %ecx
    mov $0, %edx
    add $0x100, %eax
    # 0x10a has an even low byte and an odd number of bits overall.
    setp %cl
    jp even
    int3
even:
    stc
    inc %eax
    setc %ch
    setnp %dl
    pushfl
    pop %ebx
    dec %eax
    push %ebx
    popfl
    jnp odd
    int3
odd:
    mov $0x04, %ah
    sahf
    cmovp %ecx, %ebp
    lahf
    mov %ah, %dh
    # Signed overflow and a borrow out of the low nibble, then a
    # full-width borrow with an unchanged result.
    mov $0x80000000, %ebx
    stc
    sbb $0x7fffffff, %ebx
    pushfl
    pop %ecx
    mov $10, %eax
    stc
    sbb $-1, %eax
    lea 40(%esp), %esp
    jmp done
done:
    int3
