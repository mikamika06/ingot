bits 16
org 0x7c00

BPB_SPC      equ 0x7c0d
BPB_RESERVED equ 0x7c0e
BPB_NFATS    equ 0x7c10
BPB_HIDDEN   equ 0x7c1c
BPB_FATSZ    equ 0x7c24
BPB_ROOT     equ 0x7c2c
BPB_DRIVE    equ 0x7c40

FAT_BUF      equ 0x0600
DIR_SEG      equ 0x1000
LOAD_SEG     equ 0x2000

    jmp short stage1
    nop
    times 0x5a - ($ - $$) db 0

stage1:
    cli
    xor ax, ax
    mov ds, ax
    mov es, ax
    mov ss, ax
    mov sp, 0x7c00
    sti
    cld
    mov [BPB_DRIVE], dl
    mov ah, 0x41
    mov bx, 0x55aa
    int 0x13
    jc .noext
    cmp bx, 0xaa55
    jne .noext
    mov eax, [BPB_HIDDEN]
    add eax, 2
    mov bx, 0x7e00
    call read1
    mov eax, [BPB_HIDDEN]
    add eax, 3
    mov bx, 0x8000
    call read1
    cmp word [0x81fe], 0xaa55
    jne .nostage
    jmp 0x0000:stage2
.noext:
    mov si, msg_noext
    jmp fail
.nostage:
    mov si, msg_stage
    jmp fail

read1:
    push dword 0
    push eax
    push es
    push bx
    push word 1
    push word 0x10
    mov si, sp
    mov ah, 0x42
    mov dl, [BPB_DRIVE]
    int 0x13
    lea sp, [si + 16]
    jc .err
    ret
.err:
    mov si, msg_read
    jmp fail

fail:
    lodsb
    test al, al
    jz .halt
    mov ah, 0x0e
    mov bx, 0x0007
    int 0x10
    jmp fail
.halt:
    hlt
    jmp .halt

msg_noext: db "Ingot: no LBA disk access", 13, 10, 0
msg_read: db "Ingot: disk read error", 13, 10, 0
msg_stage: db "Ingot: boot code damaged", 13, 10, 0

    times 510 - ($ - $$) db 0
    dw 0xaa55

stage2:
    movzx eax, word [BPB_RESERVED]
    add eax, [BPB_HIDDEN]
    mov [fat_start], eax
    movzx ecx, byte [BPB_NFATS]
    mov edx, [BPB_FATSZ]
.fats:
    add eax, edx
    loop .fats
    mov [data_start], eax
    mov eax, [BPB_ROOT]

.dir_cluster:
    cmp eax, 0x0ffffff8
    jae .notfound
    mov [cluster], eax
    call cluster_lba
    movzx cx, byte [BPB_SPC]
.dir_sector:
    push cx
    push eax
    push es
    mov bx, DIR_SEG
    mov es, bx
    xor bx, bx
    call read1
    pop es
    xor di, di
    mov cx, 16
.entry:
    push ds
    mov bx, DIR_SEG
    mov ds, bx
    mov al, [di]
    pop ds
    test al, al
    jz .notfound_pop
    push cx
    push di
    push ds
    push es
    mov bx, DIR_SEG
    mov es, bx
    xor bx, bx
    mov ds, bx
    mov si, name
    mov cx, 11
    repe cmpsb
    pop es
    pop ds
    pop di
    pop cx
    jne .next
    push ds
    mov bx, DIR_SEG
    mov ds, bx
    mov al, [di + 11]
    mov bx, [di + 0x14]
    mov dx, [di + 0x1a]
    mov ecx, [di + 0x1c]
    pop ds
    test al, 0x18
    jnz .next
    pop eax
    pop ax
    mov [file_size], ecx
    shl ebx, 16
    mov bx, dx
    mov eax, ebx
    jmp load
.next:
    add di, 32
    loop .entry
    pop eax
    pop cx
    inc eax
    loop .dir_sector
    mov eax, [cluster]
    call next_cluster
    jmp .dir_cluster
.notfound_pop:
    pop eax
    pop cx
.notfound:
    mov si, msg_nofile
    jmp fail

load:
    push eax
    int 0x12
    shl ax, 6
    sub ax, 0x20
    mov [seg_limit], ax
    pop eax
    mov word [load_seg], LOAD_SEG
    mov ecx, [file_size]
    add ecx, 511
    shr ecx, 9
    mov [left], ecx
    test ecx, ecx
    jz .notfound
.cluster:
    cmp eax, 2
    jb .short
    cmp eax, 0x0ffffff8
    jae .short
    mov [cluster], eax
    call cluster_lba
    movzx cx, byte [BPB_SPC]
.sector:
    cmp dword [left], 0
    je .done
    push cx
    push eax
    push es
    mov bx, [load_seg]
    cmp bx, [seg_limit]
    jae .toobig
    mov es, bx
    xor bx, bx
    call read1
    pop es
    add word [load_seg], 0x20
    dec dword [left]
    pop eax
    pop cx
    inc eax
    loop .sector
    mov eax, [cluster]
    call next_cluster
    jmp .cluster
.done:
    jmp boot
.short:
    mov si, msg_short
    jmp fail
.toobig:
    mov si, msg_big
    jmp fail
.notfound:
    mov si, msg_nofile
    jmp fail

boot:
    mov ax, 0x2401
    int 0x15
    in al, 0x92
    test al, 2
    jnz .a20
    or al, 2
    and al, 0xfe
    out 0x92, al
.a20:
    cli
    xor ax, ax
    mov ds, ax
    mov es, ax
    mov fs, ax
    mov gs, ax
    mov ss, ax
    mov sp, 0x7c00
    sti
    xor eax, eax
    xor ebx, ebx
    xor ecx, ecx
    xor esi, esi
    xor edi, edi
    xor ebp, ebp
    xor edx, edx
    mov dl, [BPB_DRIVE]
    jmp LOAD_SEG:0x0000

cluster_lba:
    sub eax, 2
    movzx ecx, byte [BPB_SPC]
    mul ecx
    add eax, [data_start]
    ret

next_cluster:
    mov ebx, eax
    shr eax, 7
    add eax, [fat_start]
    cmp eax, [fat_cached]
    je .have
    mov [fat_cached], eax
    push bx
    mov bx, FAT_BUF
    call read1
    pop bx
.have:
    and bx, 127
    shl bx, 2
    mov eax, [FAT_BUF + bx]
    and eax, 0x0fffffff
    ret

name: db "BOOTMGR    "
msg_nofile: db "Ingot: BOOTMGR not found", 13, 10, 0
msg_short: db "Ingot: BOOTMGR is damaged", 13, 10, 0
msg_big: db "Ingot: BOOTMGR is too large", 13, 10, 0

fat_start: dd 0
data_start: dd 0
cluster: dd 0
file_size: dd 0
left: dd 0
load_seg: dw 0
seg_limit: dw 0
fat_cached: dd 0xffffffff

    times 1534 - ($ - $$) db 0
    dw 0xaa55
