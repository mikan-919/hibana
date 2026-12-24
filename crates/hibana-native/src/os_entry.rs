//! OS 固有の極小システムコール / WinAPI リーフラッパと `_start` エントリポイント生成。

use crate::lir::{GlobalSlot, Gpr, SymId, TargetOs};
use crate::x86::{Cc, CodeBuf, RelocTarget, WinImport};

/// ランタイム固定関数シンボルテーブル。
#[derive(Debug, Clone, Copy)]
pub struct RuntimeSyms {
    pub start: SymId,
    pub entry_wrapper: SymId,
    pub os_write_stdout: SymId,
    pub os_write_stderr: SymId,
    pub os_alloc_arena: SymId,
    pub os_exit: SymId,
    pub rt_fail: SymId,
    pub rt_println: SymId,
    pub rt_alloc: SymId,
    pub rt_memcpy: SymId,
    pub rt_str_from_raw: SymId,
    pub rt_str_eq: SymId,
    pub rt_str_cmp: SymId,
    pub rt_str_concat: SymId,
    pub rt_str_starts_with: SymId,
    pub rt_str_len: SymId,
    pub rt_str_code: SymId,
    pub rt_str_slice: SymId,
    pub rt_str_chars: SymId,
    pub rt_str_split: SymId,
    pub rt_vec_push: SymId,
    pub rt_vec_set: SymId,
    pub rt_find_ctx: SymId,
    pub rt_deep_eq_any: SymId,
    pub rt_quote_str: SymId,
    pub rt_show_any: SymId,
    pub rt_i64_to_str: SymId,
    pub rt_parse_int: SymId,
    pub rt_int_pow: SymId,
    pub rt_f64_rem: SymId,
    pub rt_f64_floor: SymId,
    pub rt_f64_pow: SymId,
    pub rt_f64_to_str: SymId,
    pub big_init: SymId,
    pub big_copy: SymId,
    pub big_mul: SymId,
    pub big_cmp: SymId,
    pub big_sub: SymId,
    pub first_user_sym: u32,
}

impl Default for RuntimeSyms {
    fn default() -> Self {
        Self::new()
    }
}

impl RuntimeSyms {
    pub const fn new() -> Self {
        Self {
            start: SymId(0),
            entry_wrapper: SymId(1),
            os_write_stdout: SymId(2),
            os_write_stderr: SymId(3),
            os_alloc_arena: SymId(4),
            os_exit: SymId(5),
            rt_fail: SymId(6),
            rt_println: SymId(7),
            rt_alloc: SymId(8),
            rt_memcpy: SymId(9),
            rt_str_from_raw: SymId(10),
            rt_str_eq: SymId(11),
            rt_str_cmp: SymId(12),
            rt_str_concat: SymId(13),
            rt_str_starts_with: SymId(14),
            rt_str_len: SymId(15),
            rt_str_code: SymId(16),
            rt_str_slice: SymId(17),
            rt_str_chars: SymId(18),
            rt_str_split: SymId(19),
            rt_vec_push: SymId(20),
            rt_vec_set: SymId(21),
            rt_find_ctx: SymId(22),
            rt_deep_eq_any: SymId(23),
            rt_quote_str: SymId(24),
            rt_show_any: SymId(25),
            rt_i64_to_str: SymId(26),
            rt_parse_int: SymId(27),
            rt_int_pow: SymId(28),
            rt_f64_rem: SymId(29),
            rt_f64_floor: SymId(30),
            rt_f64_pow: SymId(31),
            rt_f64_to_str: SymId(32),
            big_init: SymId(33),
            big_copy: SymId(34),
            big_mul: SymId(35),
            big_cmp: SymId(36),
            big_sub: SymId(37),
            first_user_sym: 38,
        }
    }
}

/// `_start` および OS 固有リーフ関数 4 本を `CodeBuf` の先頭に出力し、`_start` の `.text` 内オフセットを返す。
pub fn emit_os_primitives(code: &mut CodeBuf, target: TargetOs, syms: &RuntimeSyms) -> u32 {
    code.align16();
    let entry_off = code.bytes.len() as u32;
    code.define_sym(syms.start);

    match target {
        TargetOs::LinuxX64 => emit_linux_primitives(code, syms),
        TargetOs::WindowsX64 => emit_windows_primitives(code, syms),
    }

    entry_off
}

fn emit_linux_primitives(code: &mut CodeBuf, syms: &RuntimeSyms) {
    // 1. _start: カーネルから rsp % 16 == 0 で起動
    code.and_imm8(Gpr::Rsp, -16);
    code.mov_imm64(Gpr::Rbp, 0);
    code.call_sym(syms.entry_wrapper);
    code.mov_imm64(Gpr::Rdi, 0);
    code.call_sym(syms.os_exit);
    code.ud2();

    // 2. os_write_stdout(buf: rdi, len: rsi) -> rax=0
    emit_linux_write_fd(code, syms.os_write_stdout, 1);

    // 3. os_write_stderr(buf: rdi, len: rsi) -> rax=0
    emit_linux_write_fd(code, syms.os_write_stderr, 2);

    // 4. os_alloc_arena(size: rdi) -> rax (失敗時は 0)
    code.align16();
    code.define_sym(syms.os_alloc_arena);
    code.mov_rr(Gpr::Rsi, Gpr::Rdi); // length
    code.mov_imm64(Gpr::Rdi, 0); // addr = NULL
    code.mov_imm64(Gpr::Rdx, 3); // PROT_READ | PROT_WRITE
    code.mov_imm64(Gpr::R10, 0x22); // MAP_PRIVATE | MAP_ANONYMOUS
    code.mov_imm64(Gpr::R8, -1); // fd = -1
    code.mov_imm64(Gpr::R9, 0); // offset = 0
    code.mov_imm64(Gpr::Rax, 9); // SYS_mmap
    code.syscall();
    // Linux mmap エラーは -4095..-1 (unsigned >= 0xFFFF_FFFF_FFFF_F001)
    code.cmp_imm32(Gpr::Rax, -4095);
    let ok_jmp = code.jcc_rel32_placeholder(Cc::B);
    code.mov_imm64(Gpr::Rax, 0);
    code.patch_local_rel32(ok_jmp);
    code.ret();

    // 5. os_exit(code: rdi) -> !
    code.align16();
    code.define_sym(syms.os_exit);
    code.mov_imm64(Gpr::Rax, 231); // SYS_exit_group
    code.syscall();
    code.ud2();
}

fn emit_linux_write_fd(code: &mut CodeBuf, sym: SymId, fd: i64) {
    code.align16();
    code.define_sym(sym);
    code.mov_rr(Gpr::Rdx, Gpr::Rsi); // remaining count
    code.mov_rr(Gpr::Rsi, Gpr::Rdi); // buf ptr
    code.mov_imm64(Gpr::Rdi, fd);

    let loop_pos = code.bytes.len();
    code.test_rr(Gpr::Rdx, Gpr::Rdx);
    let done_jz = code.jcc_rel32_placeholder(Cc::E);

    code.mov_imm64(Gpr::Rax, 1); // SYS_write
    code.syscall();
    code.test_rr(Gpr::Rax, Gpr::Rax);
    let err_jle = code.jcc_rel32_placeholder(Cc::Le);

    code.add_rr(Gpr::Rsi, Gpr::Rax);
    code.sub_rr(Gpr::Rdx, Gpr::Rax);
    let back_jmp = code.jmp_rel32_placeholder();
    code.patch_local_rel32_to(back_jmp, loop_pos);

    code.patch_local_rel32(done_jz);
    code.patch_local_rel32(err_jle);
    code.mov_imm64(Gpr::Rax, 0);
    code.ret();
}

fn emit_windows_primitives(code: &mut CodeBuf, syms: &RuntimeSyms) {
    // 1. _start: Windows ローダから rsp % 16 == 8 で call される
    // sub rsp, 0x28 (40B = 8B align + 32B Win64 shadow space) -> rsp % 16 == 0!
    code.sub_imm32(Gpr::Rsp, 0x28);

    // STD_OUTPUT_HANDLE = (DWORD)-11, STD_ERROR_HANDLE = (DWORD)-12, STD_INPUT_HANDLE = (DWORD)-10
    code.mov_imm64(Gpr::Rcx, i64::from((-11i32) as u32));
    code.call_win_iat(WinImport::GetStdHandle);
    code.store_rip_u64(RelocTarget::Data(GlobalSlot::WinStdout.offset()), Gpr::Rax);

    code.mov_imm64(Gpr::Rcx, i64::from((-12i32) as u32));
    code.call_win_iat(WinImport::GetStdHandle);
    code.store_rip_u64(RelocTarget::Data(GlobalSlot::WinStderr.offset()), Gpr::Rax);

    code.mov_imm64(Gpr::Rcx, i64::from((-10i32) as u32));
    code.call_win_iat(WinImport::GetStdHandle);
    code.store_rip_u64(RelocTarget::Data(GlobalSlot::WinStdin.offset()), Gpr::Rax);

    code.call_sym(syms.entry_wrapper);
    code.mov_imm64(Gpr::Rcx, 0);
    code.call_win_iat(WinImport::ExitProcess);
    code.ud2();

    // 2. os_write_stdout(buf: rcx, len: rdx) -> rax=0
    emit_windows_write_handle(code, syms.os_write_stdout, GlobalSlot::WinStdout);

    // 3. os_write_stderr(buf: rcx, len: rdx) -> rax=0
    emit_windows_write_handle(code, syms.os_write_stderr, GlobalSlot::WinStderr);

    // 4. os_alloc_arena(size: rcx) -> rax (VirtualAlloc(NULL, size, MEM_COMMIT|MEM_RESERVE, PAGE_READWRITE))
    code.align16();
    code.define_sym(syms.os_alloc_arena);
    code.sub_imm32(Gpr::Rsp, 0x28);
    code.mov_rr(Gpr::Rdx, Gpr::Rcx); // dwSize
    code.mov_imm64(Gpr::Rcx, 0); // lpAddress = NULL
    code.mov_imm64(Gpr::R8, 0x3000); // MEM_COMMIT | MEM_RESERVE
    code.mov_imm64(Gpr::R9, 0x04); // PAGE_READWRITE
    code.call_win_iat(WinImport::VirtualAlloc);
    code.add_imm32(Gpr::Rsp, 0x28);
    code.ret();

    // 5. os_exit(code: rcx) -> !
    code.align16();
    code.define_sym(syms.os_exit);
    code.sub_imm32(Gpr::Rsp, 0x28);
    code.call_win_iat(WinImport::ExitProcess);
    code.ud2();
}

fn emit_windows_write_handle(code: &mut CodeBuf, sym: SymId, handle_slot: GlobalSlot) {
    // Entry: rsp % 16 == 8. push rbx (8) + push rdi (8) + sub rsp, 0x38 (56) => 8+16+56 = 80 (16B 整合!)
    code.align16();
    code.define_sym(sym);
    code.push(Gpr::Rbx);
    code.push(Gpr::Rdi);
    code.sub_imm32(Gpr::Rsp, 0x38);
    code.mov_rr(Gpr::Rbx, Gpr::Rcx); // buf ptr
    code.mov_rr(Gpr::Rdi, Gpr::Rdx); // remaining len

    let loop_pos = code.bytes.len();
    code.test_rr(Gpr::Rdi, Gpr::Rdi);
    let done_jz = code.jcc_rel32_placeholder(Cc::E);

    code.load_rip_u64(Gpr::Rcx, RelocTarget::Data(handle_slot.offset())); // hFile
    code.mov_rr(Gpr::Rdx, Gpr::Rbx); // lpBuffer
    code.mov_rr(Gpr::R8, Gpr::Rdi); // nNumberOfBytesToWrite
    code.lea_mem(Gpr::R9, Gpr::Rsp, 40); // &written
    code.mov_imm64(Gpr::Rax, 0);
    code.store_u64(Gpr::Rsp, 32, Gpr::Rax); // lpOverlapped = NULL (第 5 引数)
    code.call_win_iat(WinImport::WriteFile);
    code.test_rr(Gpr::Rax, Gpr::Rax);
    let fail_jz = code.jcc_rel32_placeholder(Cc::E);

    code.load_u32(Gpr::Rax, Gpr::Rsp, 40);
    code.test_rr(Gpr::Rax, Gpr::Rax);
    let zero_jz = code.jcc_rel32_placeholder(Cc::E);

    code.add_rr(Gpr::Rbx, Gpr::Rax);
    code.sub_rr(Gpr::Rdi, Gpr::Rax);
    let back_jmp = code.jmp_rel32_placeholder();
    code.patch_local_rel32_to(back_jmp, loop_pos);

    code.patch_local_rel32(done_jz);
    code.patch_local_rel32(fail_jz);
    code.patch_local_rel32(zero_jz);
    code.mov_imm64(Gpr::Rax, 0);
    code.add_imm32(Gpr::Rsp, 0x38);
    code.pop(Gpr::Rdi);
    code.pop(Gpr::Rbx);
    code.ret();
}
