bits 16
org 0x0600

start:
    cli
    xor ax, ax
    mov ss, ax
    mov sp, 0x7c00
    mov ds, ax
    mov es, ax
    sti
    cld
    mov si, 0x7c00
    mov di, 0x0600
    mov cx, 256
    rep movsw
    jmp 0x0000:relocated

relocated:
    mov [drive], dl
    mov si, 0x07be
    mov cx, 4
.find:
    test byte [si], 0x80
    jnz .found
    add si, 16
    loop .find
    mov si, msg_noactive
    jmp fail

.found:
    mov [entry], si
    mov ah, 0x41
    mov bx, 0x55aa
    mov dl, [drive]
    int 0x13
    jc .noext
    cmp bx, 0xaa55
    jne .noext
    mov si, [entry]
    mov eax, [si + 8]
    mov [dap_lba], eax
    mov si, dap
    mov ah, 0x42
    mov dl, [drive]
    int 0x13
    jc .readerr
    cmp word [0x7dfe], 0xaa55
    jne .nosig
    mov si, [entry]
    mov dl, [drive]
    jmp 0x0000:0x7c00
.noext:
    mov si, msg_noext
    jmp fail
.readerr:
    mov si, msg_read
    jmp fail
.nosig:
    mov si, msg_nosig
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

dap:
    db 0x10, 0
    dw 1
    dw 0x7c00, 0
dap_lba:
    dd 0, 0

drive: db 0
entry: dw 0

msg_noactive: db "Ingot: no active partition", 0
msg_noext: db "Ingot: this BIOS cannot read the drive by LBA", 0
msg_read: db "Ingot: read error", 0
msg_nosig: db "Ingot: the partition is not bootable", 0

times 440 - ($ - $$) db 0
