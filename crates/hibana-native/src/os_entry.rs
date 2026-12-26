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
    pub os_get_cmdline: SymId,
    pub os_open_read: SymId,
    pub os_open_write_trunc: SymId,
    pub os_read_fd: SymId,
    pub os_write_fd: SymId,
    pub os_close_fd: SymId,
    pub rt_env_args: SymId,
    pub rt_fs_read_text: SymId,
    pub rt_fs_write_text: SymId,
    pub rt_fs_write_bytes: SymId,
    pub os_file_exists: SymId,
    pub os_get_env_block: SymId,
    pub os_free_env_block: SymId,
    pub rt_eprintln: SymId,
    pub rt_f64_ceil: SymId,
    pub rt_f64_round: SymId,
    pub rt_str_ends_with: SymId,
    pub rt_str_contains: SymId,
    pub rt_str_index_of: SymId,
    pub rt_char_from_code: SymId,
    pub rt_str_to_utf8_bytes: SymId,
    pub rt_str_from_utf8_bytes: SymId,
    pub rt_parse_float: SymId,
    pub rt_env_var: SymId,
    pub rt_fs_read_bytes: SymId,
    pub rt_fs_exists: SymId,
    pub os_linux_syscall: SymId,
    pub os_winhttp_open: SymId,
    pub os_winhttp_set_timeouts: SymId,
    pub os_winhttp_connect: SymId,
    pub os_winhttp_open_request: SymId,
    pub os_winhttp_set_option: SymId,
    pub os_winhttp_send_request: SymId,
    pub os_winhttp_receive_response: SymId,
    pub os_winhttp_query_headers: SymId,
    pub os_winhttp_read_data: SymId,
    pub os_winhttp_close_handle: SymId,
    pub rt_linux_getrandom: SymId,
    pub rt_linux_unix_time: SymId,
    pub rt_linux_read_file_opt: SymId,
    pub rt_linux_udp_query: SymId,
    pub rt_linux_tcp_connect: SymId,
    pub rt_linux_tcp_write: SymId,
    pub rt_linux_tcp_read: SymId,
    pub rt_linux_tcp_close: SymId,
    pub rt_winhttp_raw: SymId,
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
            os_get_cmdline: SymId(38),
            os_open_read: SymId(39),
            os_open_write_trunc: SymId(40),
            os_read_fd: SymId(41),
            os_write_fd: SymId(42),
            os_close_fd: SymId(43),
            rt_env_args: SymId(44),
            rt_fs_read_text: SymId(45),
            rt_fs_write_text: SymId(46),
            rt_fs_write_bytes: SymId(47),
            os_file_exists: SymId(48),
            os_get_env_block: SymId(49),
            os_free_env_block: SymId(50),
            rt_eprintln: SymId(51),
            rt_f64_ceil: SymId(52),
            rt_f64_round: SymId(53),
            rt_str_ends_with: SymId(54),
            rt_str_contains: SymId(55),
            rt_str_index_of: SymId(56),
            rt_char_from_code: SymId(57),
            rt_str_to_utf8_bytes: SymId(58),
            rt_str_from_utf8_bytes: SymId(59),
            rt_parse_float: SymId(60),
            rt_env_var: SymId(61),
            rt_fs_read_bytes: SymId(62),
            rt_fs_exists: SymId(63),
            os_linux_syscall: SymId(64),
            os_winhttp_open: SymId(65),
            os_winhttp_set_timeouts: SymId(66),
            os_winhttp_connect: SymId(67),
            os_winhttp_open_request: SymId(68),
            os_winhttp_set_option: SymId(69),
            os_winhttp_send_request: SymId(70),
            os_winhttp_receive_response: SymId(71),
            os_winhttp_query_headers: SymId(72),
            os_winhttp_read_data: SymId(73),
            os_winhttp_close_handle: SymId(74),
            rt_linux_getrandom: SymId(75),
            rt_linux_unix_time: SymId(76),
            rt_linux_read_file_opt: SymId(77),
            rt_linux_udp_query: SymId(78),
            rt_linux_tcp_connect: SymId(79),
            rt_linux_tcp_write: SymId(80),
            rt_linux_tcp_read: SymId(81),
            rt_linux_tcp_close: SymId(82),
            rt_winhttp_raw: SymId(83),
            first_user_sym: 84,
        }
    }
}

/// `_start` および OS 固有リーフ関数を `CodeBuf` の先頭に出力し、`_start` の `.text` 内オフセットを返す。
pub fn emit_os_primitives(
    code: &mut CodeBuf,
    target: TargetOs,
    syms: &RuntimeSyms,
    needs_net: bool,
) -> u32 {
    code.align16();
    let entry_off = code.bytes.len() as u32;
    code.define_sym(syms.start);

    match target {
        TargetOs::LinuxX64 => emit_linux_primitives(code, syms, needs_net),
        TargetOs::WindowsX64 => emit_windows_primitives(code, syms, needs_net),
    }

    entry_off
}

fn emit_linux_primitives(code: &mut CodeBuf, syms: &RuntimeSyms, needs_net: bool) {
    // 1. _start: カーネルスタック先頭 [rsp]=argc, rsp+8=argv, rsp+16+argc*8=envp を .data に退避してから 16B 整合
    code.load_u64(Gpr::Rax, Gpr::Rsp, 0);
    code.lea_mem(Gpr::Rcx, Gpr::Rsp, 8);
    code.store_rip_u64(RelocTarget::Data(GlobalSlot::LinuxArgc.offset()), Gpr::Rax);
    code.store_rip_u64(RelocTarget::Data(GlobalSlot::LinuxArgv.offset()), Gpr::Rcx);
    code.mov_rr(Gpr::Rdx, Gpr::Rax);
    code.add_rr(Gpr::Rdx, Gpr::Rdx);
    code.add_rr(Gpr::Rdx, Gpr::Rdx);
    code.add_rr(Gpr::Rdx, Gpr::Rdx);
    code.add_rr(Gpr::Rdx, Gpr::Rcx);
    code.add_imm32(Gpr::Rdx, 8);
    code.store_rip_u64(RelocTarget::Data(GlobalSlot::LinuxEnvp.offset()), Gpr::Rdx);
    code.and_imm8(Gpr::Rsp, -16);
    code.mov_imm64(Gpr::Rbp, 0);
    code.call_sym(syms.entry_wrapper);
    code.mov_imm64(Gpr::Rdi, 0);
    code.call_sym(syms.os_exit);
    code.ud2();

    // 2. os_write_stdout(buf: rdi, len: rsi) -> rax=0
    emit_linux_write_fixed_fd(code, syms.os_write_stdout, 1);

    // 3. os_write_stderr(buf: rdi, len: rsi) -> rax=0
    emit_linux_write_fixed_fd(code, syms.os_write_stderr, 2);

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

    // 6. os_get_cmdline() -> 0 (Linux は LinuxArgc/LinuxArgv を使うため 0 を返す)
    code.align16();
    code.define_sym(syms.os_get_cmdline);
    code.mov_imm64(Gpr::Rax, 0);
    code.ret();

    // 7. os_open_read(cstr_ptr: rdi) -> fd (>= 0) or -1
    code.align16();
    code.define_sym(syms.os_open_read);
    code.mov_rr(Gpr::Rsi, Gpr::Rdi); // pathname
    code.mov_imm64(Gpr::Rdi, -100); // AT_FDCWD
    code.mov_imm64(Gpr::Rdx, 0); // O_RDONLY
    code.mov_imm64(Gpr::R10, 0);
    code.mov_imm64(Gpr::Rax, 257); // SYS_openat
    code.syscall();
    code.test_rr(Gpr::Rax, Gpr::Rax);
    let open_r_ok = code.jcc_rel32_placeholder(Cc::Ge);
    code.mov_imm64(Gpr::Rax, -1);
    code.patch_local_rel32(open_r_ok);
    code.ret();

    // 8. os_open_write_trunc(cstr_ptr: rdi) -> fd (>= 0) or -1
    code.align16();
    code.define_sym(syms.os_open_write_trunc);
    code.mov_rr(Gpr::Rsi, Gpr::Rdi); // pathname
    code.mov_imm64(Gpr::Rdi, -100); // AT_FDCWD
    code.mov_imm64(Gpr::Rdx, 0x241); // O_WRONLY | O_CREAT | O_TRUNC (1 | 0x40 | 0x200)
    code.mov_imm64(Gpr::R10, 0o644); // mode
    code.mov_imm64(Gpr::Rax, 257); // SYS_openat
    code.syscall();
    code.test_rr(Gpr::Rax, Gpr::Rax);
    let open_w_ok = code.jcc_rel32_placeholder(Cc::Ge);
    code.mov_imm64(Gpr::Rax, -1);
    code.patch_local_rel32(open_w_ok);
    code.ret();

    // 9. os_read_fd(fd: rdi, buf: rsi, cap: rdx) -> n_bytes (>= 0) or -1
    code.align16();
    code.define_sym(syms.os_read_fd);
    code.mov_imm64(Gpr::Rax, 0); // SYS_read
    code.syscall();
    code.test_rr(Gpr::Rax, Gpr::Rax);
    let read_ok = code.jcc_rel32_placeholder(Cc::Ge);
    code.mov_imm64(Gpr::Rax, -1);
    code.patch_local_rel32(read_ok);
    code.ret();

    // 10. os_write_fd(fd: rdi, buf: rsi, len: rdx) -> 0 (ok) or -1 (err)
    code.align16();
    code.define_sym(syms.os_write_fd);
    let w_loop = code.bytes.len();
    code.test_rr(Gpr::Rdx, Gpr::Rdx);
    let w_done = code.jcc_rel32_placeholder(Cc::E);
    code.mov_imm64(Gpr::Rax, 1); // SYS_write
    code.syscall();
    code.test_rr(Gpr::Rax, Gpr::Rax);
    let w_err = code.jcc_rel32_placeholder(Cc::Le);
    code.add_rr(Gpr::Rsi, Gpr::Rax);
    code.sub_rr(Gpr::Rdx, Gpr::Rax);
    let w_back = code.jmp_rel32_placeholder();
    code.patch_local_rel32_to(w_back, w_loop);
    code.patch_local_rel32(w_done);
    code.mov_imm64(Gpr::Rax, 0);
    code.ret();
    code.patch_local_rel32(w_err);
    code.mov_imm64(Gpr::Rax, -1);
    code.ret();

    // 11. os_close_fd(fd: rdi) -> 0
    code.align16();
    code.define_sym(syms.os_close_fd);
    code.mov_imm64(Gpr::Rax, 3); // SYS_close
    code.syscall();
    code.mov_imm64(Gpr::Rax, 0);
    code.ret();

    // 12. os_file_exists(cstr_ptr: rdi) -> 1 or 0
    code.align16();
    code.define_sym(syms.os_file_exists);
    code.mov_rr(Gpr::Rsi, Gpr::Rdi); // pathname
    code.mov_imm64(Gpr::Rdi, -100); // AT_FDCWD
    code.mov_imm64(Gpr::Rdx, 0); // F_OK
    code.mov_imm64(Gpr::Rax, 269); // SYS_faccessat
    code.syscall();
    code.test_rr(Gpr::Rax, Gpr::Rax);
    code.setcc_u64(Cc::E, Gpr::Rax);
    code.ret();

    // 13. os_get_env_block() -> 0 (Linux は GlobalSlot::LinuxEnvp を使用)
    code.align16();
    code.define_sym(syms.os_get_env_block);
    code.mov_imm64(Gpr::Rax, 0);
    code.ret();

    // 14. os_free_env_block(ptr: rdi) -> 0
    code.align16();
    code.define_sym(syms.os_free_env_block);
    code.mov_imm64(Gpr::Rax, 0);
    code.ret();

    if needs_net {
        // 15. os_linux_syscall(nr: rdi, a1: rsi, a2: rdx, a3: rcx, a4: r8, a5: r9) -> rax (a6 = 0)
        code.align16();
        code.define_sym(syms.os_linux_syscall);
        code.mov_rr(Gpr::Rax, Gpr::Rdi);
        code.mov_rr(Gpr::Rdi, Gpr::Rsi);
        code.mov_rr(Gpr::Rsi, Gpr::Rdx);
        code.mov_rr(Gpr::Rdx, Gpr::Rcx);
        code.mov_rr(Gpr::R10, Gpr::R8);
        code.mov_rr(Gpr::R8, Gpr::R9);
        code.mov_imm64(Gpr::R9, 0);
        code.syscall();
        code.ret();
    }
}

fn emit_linux_write_fixed_fd(code: &mut CodeBuf, sym: SymId, fd: i64) {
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

fn emit_windows_primitives(code: &mut CodeBuf, syms: &RuntimeSyms, needs_net: bool) {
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

    // 6. os_get_cmdline() -> cstr_ptr (GetCommandLineA)
    code.align16();
    code.define_sym(syms.os_get_cmdline);
    code.sub_imm32(Gpr::Rsp, 0x28);
    code.call_win_iat(WinImport::GetCommandLineA);
    code.add_imm32(Gpr::Rsp, 0x28);
    code.ret();

    // 7. os_open_read(cstr_ptr: rcx) -> handle or -1 (INVALID_HANDLE_VALUE)
    code.align16();
    code.define_sym(syms.os_open_read);
    // 7 args: shadow [0..32], arg5 [32], arg6 [40], arg7 [48] -> sub rsp, 0x48 (72B, 8+72=80 % 16 == 0)
    code.sub_imm32(Gpr::Rsp, 0x48);
    code.mov_imm64(Gpr::Rdx, 0x8000_0000); // GENERIC_READ
    code.mov_imm64(Gpr::R8, 1); // FILE_SHARE_READ
    code.mov_imm64(Gpr::R9, 0); // lpSecurityAttributes = NULL
    code.mov_imm64(Gpr::Rax, 3); // OPEN_EXISTING
    code.store_u64(Gpr::Rsp, 32, Gpr::Rax);
    code.mov_imm64(Gpr::Rax, 0x80); // FILE_ATTRIBUTE_NORMAL
    code.store_u64(Gpr::Rsp, 40, Gpr::Rax);
    code.mov_imm64(Gpr::Rax, 0); // hTemplateFile = NULL
    code.store_u64(Gpr::Rsp, 48, Gpr::Rax);
    code.call_win_iat(WinImport::CreateFileA);
    code.add_imm32(Gpr::Rsp, 0x48);
    code.ret();

    // 8. os_open_write_trunc(cstr_ptr: rcx) -> handle or -1
    code.align16();
    code.define_sym(syms.os_open_write_trunc);
    code.sub_imm32(Gpr::Rsp, 0x48);
    code.mov_imm64(Gpr::Rdx, 0x4000_0000); // GENERIC_WRITE
    code.mov_imm64(Gpr::R8, 0); // dwShareMode = 0
    code.mov_imm64(Gpr::R9, 0); // lpSecurityAttributes = NULL
    code.mov_imm64(Gpr::Rax, 2); // CREATE_ALWAYS
    code.store_u64(Gpr::Rsp, 32, Gpr::Rax);
    code.mov_imm64(Gpr::Rax, 0x80); // FILE_ATTRIBUTE_NORMAL
    code.store_u64(Gpr::Rsp, 40, Gpr::Rax);
    code.mov_imm64(Gpr::Rax, 0); // hTemplateFile = NULL
    code.store_u64(Gpr::Rsp, 48, Gpr::Rax);
    code.call_win_iat(WinImport::CreateFileA);
    code.add_imm32(Gpr::Rsp, 0x48);
    code.ret();

    // 9. os_read_fd(handle_or_zero_for_stdin: rcx, buf: rdx, cap: r8) -> n_bytes (>= 0) or -1
    code.align16();
    code.define_sym(syms.os_read_fd);
    code.sub_imm32(Gpr::Rsp, 0x38); // 8 + 56 = 64 % 16 == 0
    code.test_rr(Gpr::Rcx, Gpr::Rcx);
    let has_h = code.jcc_rel32_placeholder(Cc::Ne);
    code.load_rip_u64(Gpr::Rcx, RelocTarget::Data(GlobalSlot::WinStdin.offset()));
    code.patch_local_rel32(has_h);
    code.lea_mem(Gpr::R9, Gpr::Rsp, 40); // &bytes_read
    code.mov_imm64(Gpr::Rax, 0);
    code.store_u32(Gpr::Rsp, 40, Gpr::Rax);
    code.store_u64(Gpr::Rsp, 32, Gpr::Rax); // lpOverlapped = NULL
    code.call_win_iat(WinImport::ReadFile);
    code.test_rr(Gpr::Rax, Gpr::Rax);
    let rf_fail = code.jcc_rel32_placeholder(Cc::E);
    code.load_u32(Gpr::Rax, Gpr::Rsp, 40);
    code.add_imm32(Gpr::Rsp, 0x38);
    code.ret();
    code.patch_local_rel32(rf_fail);
    // Windows 無名パイプの書き込み端クローズ時は ReadFile が FALSE かつ GetLastError() == ERROR_BROKEN_PIPE (109) を返すため EOF (0) として扱う
    code.call_win_iat(WinImport::GetLastError);
    code.cmp_imm32(Gpr::Rax, 109); // ERROR_BROKEN_PIPE
    let rf_real_err = code.jcc_rel32_placeholder(Cc::Ne);
    code.mov_imm64(Gpr::Rax, 0);
    code.add_imm32(Gpr::Rsp, 0x38);
    code.ret();
    code.patch_local_rel32(rf_real_err);
    code.mov_imm64(Gpr::Rax, -1);
    code.add_imm32(Gpr::Rsp, 0x38);
    code.ret();

    // 10. os_write_fd(handle: rcx, buf: rdx, len: r8) -> 0 (ok) or -1 (err)
    code.align16();
    code.define_sym(syms.os_write_fd);
    // push rbx(8) + push rdi(8) + push rsi(8) + sub rsp, 0x30(48) => 8+24+48 = 80 % 16 == 0
    code.push(Gpr::Rbx);
    code.push(Gpr::Rdi);
    code.push(Gpr::Rsi);
    code.sub_imm32(Gpr::Rsp, 0x30);
    code.mov_rr(Gpr::Rsi, Gpr::Rcx); // handle
    code.mov_rr(Gpr::Rbx, Gpr::Rdx); // buf
    code.mov_rr(Gpr::Rdi, Gpr::R8); // remaining

    let wf_loop = code.bytes.len();
    code.test_rr(Gpr::Rdi, Gpr::Rdi);
    let wf_done = code.jcc_rel32_placeholder(Cc::E);
    code.mov_rr(Gpr::Rcx, Gpr::Rsi);
    code.mov_rr(Gpr::Rdx, Gpr::Rbx);
    code.mov_rr(Gpr::R8, Gpr::Rdi);
    code.lea_mem(Gpr::R9, Gpr::Rsp, 40); // &written
    code.mov_imm64(Gpr::Rax, 0);
    code.store_u64(Gpr::Rsp, 32, Gpr::Rax); // lpOverlapped = NULL
    code.call_win_iat(WinImport::WriteFile);
    code.test_rr(Gpr::Rax, Gpr::Rax);
    let wf_err = code.jcc_rel32_placeholder(Cc::E);
    code.load_u32(Gpr::Rax, Gpr::Rsp, 40);
    code.test_rr(Gpr::Rax, Gpr::Rax);
    let wf_zero = code.jcc_rel32_placeholder(Cc::E);
    code.add_rr(Gpr::Rbx, Gpr::Rax);
    code.sub_rr(Gpr::Rdi, Gpr::Rax);
    let wf_back = code.jmp_rel32_placeholder();
    code.patch_local_rel32_to(wf_back, wf_loop);

    code.patch_local_rel32(wf_done);
    code.mov_imm64(Gpr::Rax, 0);
    code.add_imm32(Gpr::Rsp, 0x30);
    code.pop(Gpr::Rsi);
    code.pop(Gpr::Rdi);
    code.pop(Gpr::Rbx);
    code.ret();

    code.patch_local_rel32(wf_err);
    code.patch_local_rel32(wf_zero);
    code.mov_imm64(Gpr::Rax, -1);
    code.add_imm32(Gpr::Rsp, 0x30);
    code.pop(Gpr::Rsi);
    code.pop(Gpr::Rdi);
    code.pop(Gpr::Rbx);
    code.ret();

    // 11. os_close_fd(handle: rcx) -> 0
    code.align16();
    code.define_sym(syms.os_close_fd);
    code.sub_imm32(Gpr::Rsp, 0x28);
    code.call_win_iat(WinImport::CloseHandle);
    code.mov_imm64(Gpr::Rax, 0);
    code.add_imm32(Gpr::Rsp, 0x28);
    code.ret();

    // 12. os_file_exists(cstr_ptr: rcx) -> 1 or 0 (GetFileAttributesA != INVALID_FILE_ATTRIBUTES)
    code.align16();
    code.define_sym(syms.os_file_exists);
    code.sub_imm32(Gpr::Rsp, 0x28);
    code.call_win_iat(WinImport::GetFileAttributesA);
    code.mov_imm64(Gpr::Rcx, 0xFFFF_FFFF);
    code.and_rr(Gpr::Rax, Gpr::Rcx);
    code.cmp_rr(Gpr::Rax, Gpr::Rcx);
    code.setcc_u64(Cc::Ne, Gpr::Rax);
    code.add_imm32(Gpr::Rsp, 0x28);
    code.ret();

    // 13. os_get_env_block() -> ptr (GetEnvironmentStringsA)
    code.align16();
    code.define_sym(syms.os_get_env_block);
    code.sub_imm32(Gpr::Rsp, 0x28);
    code.call_win_iat(WinImport::GetEnvironmentStringsA);
    code.add_imm32(Gpr::Rsp, 0x28);
    code.ret();

    // 14. os_free_env_block(ptr: rcx) -> 0 (FreeEnvironmentStringsA)
    code.align16();
    code.define_sym(syms.os_free_env_block);
    code.sub_imm32(Gpr::Rsp, 0x28);
    code.call_win_iat(WinImport::FreeEnvironmentStringsA);
    code.mov_imm64(Gpr::Rax, 0);
    code.add_imm32(Gpr::Rsp, 0x28);
    code.ret();

    if needs_net {
        for (sym, imp) in [
            (syms.os_winhttp_open, WinImport::WinHttpOpen),
            (syms.os_winhttp_set_timeouts, WinImport::WinHttpSetTimeouts),
            (syms.os_winhttp_connect, WinImport::WinHttpConnect),
            (syms.os_winhttp_open_request, WinImport::WinHttpOpenRequest),
            (syms.os_winhttp_set_option, WinImport::WinHttpSetOption),
            (syms.os_winhttp_send_request, WinImport::WinHttpSendRequest),
            (
                syms.os_winhttp_receive_response,
                WinImport::WinHttpReceiveResponse,
            ),
            (
                syms.os_winhttp_query_headers,
                WinImport::WinHttpQueryHeaders,
            ),
            (syms.os_winhttp_read_data, WinImport::WinHttpReadData),
            (syms.os_winhttp_close_handle, WinImport::WinHttpCloseHandle),
        ] {
            code.align16();
            code.define_sym(sym);
            code.jmp_win_iat(imp);
        }
    }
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
