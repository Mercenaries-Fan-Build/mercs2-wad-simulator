use super::*;
use crate::reachscan::Sec;

const AT: u32 = 0x401000;

fn code(bytes: &[u8]) -> CodeMap {
    CodeMap { secs: vec![Sec { name: ".text".into(), start: AT, exec: true, bytes: bytes.to_vec() }] }
}

fn read_one(bytes: &[u8], known: &HashMap<u32, Summary>) -> Facts {
    read(&code(bytes), AT, &[(AT, AT + bytes.len() as u32)], known)
}

fn params(f: &Facts) -> Vec<(String, Vec<&'static str>)> {
    f.summary.params.iter().map(|(q, t)| (q.to_string(), Type::names(t))).collect()
}

#[test]
fn a_register_argument_is_followed_through_the_copy_that_is_used() {
    // push esi; mov esi, eax; movss xmm0, [esi+0x2c]; mulss xmm0, [esp+8]; movss [esi+0x40], xmm0; pop esi; ret 4
    let f = read_one(
        &[0x56, 0x8b, 0xf0, 0xf3, 0x0f, 0x10, 0x46, 0x2c, 0xf3, 0x0f, 0x59, 0x44, 0x24, 0x08, 0xf3, 0x0f, 0x11, 0x46, 0x40, 0x5e, 0xc2, 0x04, 0x00],
        &HashMap::new(),
    );
    assert_eq!(params(&f), [("EAX".to_string(), vec!["pointer"]), ("stack+4".to_string(), vec!["float"])], "ESI is only put away");
    let seen: Vec<_> = f.accesses.iter().map(|a| (a.place.to_string(), a.ty, a.read, a.write)).collect();
    assert_eq!(seen, [("EAX+0x2c".to_string(), Type::Float, true, false), ("EAX+0x40".to_string(), Type::Float, false, true)]);
    assert_eq!((f.summary.cleans, f.stack_checked, f.summary.keeps[6]), (Some(4), true, true));
}

#[test]
fn an_aligned_frame_gives_its_registers_back() {
    // push ebp; mov ebp, esp; and esp, -16; sub esp, 12; push edi; mov edi, [ebp+8]; pop edi; mov esp, ebp; pop ebp; ret
    let f = read_one(&[0x55, 0x8b, 0xec, 0x83, 0xe4, 0xf0, 0x83, 0xec, 0x0c, 0x57, 0x8b, 0x7d, 0x08, 0x5f, 0x8b, 0xe5, 0x5d, 0xc3], &HashMap::new());
    assert_eq!((f.stack_checked, f.summary.keeps), (true, [true; 8]));
}

#[test]
fn a_register_that_is_never_popped_is_handed_over() {
    // mov edi, edi; push esi; call AT+0x100; ret
    let bytes = [0x8b, 0xff, 0x56, 0xe8, 0xf8, 0x00, 0x00, 0x00, 0xc3];
    let f = read_one(&bytes, &HashMap::new());
    assert_eq!(f.calls[0].passes, [(Param::Stack(4), Val::param(Param::Reg(6)))]);
    assert!(f.stack_checked, "an unknown callee takes what was pushed for it");
}

#[test]
fn constants_pushed_first_are_arguments_unless_an_exception_handler_follows() {
    // push 0; push 1; call AT+0x100; ret
    let call = read_one(&[0x6a, 0x00, 0x6a, 0x01, 0xe8, 0xf7, 0x00, 0x00, 0x00, 0xc3], &HashMap::new());
    assert_eq!(call.calls[0].passes, [(Param::Stack(4), Val::Const(1)), (Param::Stack(8), Val::Const(0))]);
    // push -1; push 0x500000; mov eax, fs:[0]; push eax; call AT+0x100; add esp, 12; ret
    let handler = read_one(
        &[0x6a, 0xff, 0x68, 0x00, 0x00, 0x50, 0x00, 0x64, 0xa1, 0x00, 0x00, 0x00, 0x00, 0x50, 0xe8, 0xed, 0x00, 0x00, 0x00, 0x83, 0xc4, 0x0c, 0xc3],
        &HashMap::new(),
    );
    assert!(!handler.calls[0].passes.iter().any(|(_, v)| *v == Val::Const(0x500000)), "{:?}", handler.calls[0].passes);
}

#[test]
fn a_convert_into_a_register_does_not_take_what_was_in_it() {
    // cvtsi2ss xmm5, edi; ret
    let f = read_one(&[0xf3, 0x0f, 0x2a, 0xef, 0xc3], &HashMap::new());
    assert_eq!(params(&f), [("EDI".to_string(), vec!["integer"])]);
}

#[test]
fn an_end_that_is_known_says_what_every_end_takes_off_the_stack() {
    // test eax, eax; je +3; ret 8; jmp [0x500000]
    let f = read_one(&[0x85, 0xc0, 0x74, 0x03, 0xc2, 0x08, 0x00, 0xff, 0x25, 0x00, 0x00, 0x50, 0x00], &HashMap::new());
    assert_eq!(f.summary.cleans, Some(8));
}

#[test]
fn a_callee_that_lost_the_stack_still_keeps_the_callers_registers() {
    // mov esp, [eax]; ret
    let f = read_one(&[0x8b, 0x20, 0xc3], &HashMap::new());
    assert!(!f.stack_checked);
    assert_eq!([3, 5, 6, 7].map(|n: usize| f.summary.keeps[n]), [true; 4]);
}

#[test]
fn what_a_callee_uses_makes_the_register_an_argument_of_its_caller() {
    let callee = Summary { params: BTreeMap::from([(Param::Reg(6), BTreeSet::from([Type::Pointer]))]), cleans: Some(0), keeps: [true; 8], fpu: Some(0), returns: true, frame: None };
    // call AT+0x100; ret
    let f = read_one(&[0xe8, 0xfb, 0x00, 0x00, 0x00, 0xc3], &HashMap::from([(AT + 0x100, callee)]));
    assert_eq!(params(&f), [("ESI".to_string(), vec!["pointer"])]);
}

#[test]
fn minus_one_written_with_or_reads_nothing() {
    // or eax, -1; ret
    assert_eq!(params(&read_one(&[0x83, 0xc8, 0xff, 0xc3], &HashMap::new())), []);
}

#[test]
fn a_result_is_used_also_where_it_meets_another_one() {
    // call AT+0x100; mov esi, eax; test ecx, ecx; je +7; call AT+0x100; mov esi, eax; mov eax, [esi]; ret
    let f = read_one(
        &[0xe8, 0xfb, 0, 0, 0, 0x8b, 0xf0, 0x85, 0xc9, 0x74, 0x07, 0xe8, 0xf0, 0, 0, 0, 0x8b, 0xf0, 0x8b, 0x06, 0xc3],
        &HashMap::new(),
    );
    assert_eq!(f.results_used, BTreeSet::from([AT, AT + 11]));
}

#[test]
fn a_float_left_in_xmm0_is_seen_to_be_used() {
    // call AT+0x100; movss [esi], xmm0; call AT+0x100; ret
    let f = read_one(&[0xe8, 0xfb, 0, 0, 0, 0xf3, 0x0f, 0x11, 0x06, 0xe8, 0xf2, 0, 0, 0, 0xc3], &HashMap::new());
    assert_eq!(f.xmm0_used, BTreeSet::from([AT]));
    assert!(!f.leaves_xmm0);
}

#[test]
fn the_room_a_helper_makes_is_no_argument() {
    // push ecx; lea ecx, [esp+4]; sub ecx, eax; mov eax, ecx; pop ecx; xchg eax, esp; mov eax, [eax]; push eax; ret
    let helper = read_one(&[0x51, 0x8d, 0x4c, 0x24, 0x04, 0x2b, 0xc8, 0x8b, 0xc1, 0x59, 0x94, 0x8b, 0x00, 0x50, 0xc3], &HashMap::new()).summary;
    assert_eq!(helper.frame, Some(Frame::Exact));
    // mov eax, 0x2000; call AT+0x100; mov ecx, [esp+0x1000]; mov edx, [esp+0x2004]; add esp, 0x2000; ret
    let f = read_one(
        &[0xb8, 0, 0x20, 0, 0, 0xe8, 0xf6, 0, 0, 0, 0x8b, 0x8c, 0x24, 0, 0x10, 0, 0, 0x8b, 0x94, 0x24, 0x04, 0x20, 0, 0, 0x81, 0xc4, 0, 0x20, 0, 0, 0xc3],
        &HashMap::from([(AT + 0x100, helper)]),
    );
    assert_eq!(params(&f), [("stack+4".to_string(), vec!["4 bytes"])]);
    assert!(f.stack_checked);
}
