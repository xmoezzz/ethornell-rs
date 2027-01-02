//! A short path for the instructions that scripts run most.
//!
//! The manager programs of a game poll their tables in every frame. That is
//! tens of thousands of instructions, and nearly all of them are pushes,
//! loads, stores, operators and branches on numbers. This path runs them from
//! a compact copy of the program. It stops in front of an instruction that it
//! does not know, an operand that is not a number, a typed shadow, the wrap of
//! the operand ring and every error, and leaves the state that
//! `dispatch_program` needs to go on from there.
use crate::script::{BpInstruction, BpOpcode, BpProgram};
use crate::{CODE_WINDOW_OFFSET, LOCAL_MEMORY_BASE, OPERAND_STACK_CAPACITY, Value, Vm, operator, read_op_i32, read_op_u8, read_op_u32};
use std::sync::Arc;

const OTHER: u8 = 0xff;
const NO_TARGET: u32 = u32::MAX;

#[derive(Clone, Copy, Debug)]
struct Op {
    code: u8,
    width: u8,
    offset: u32,
    value: u32,
    /// For a pushed code offset: the index of the instruction there.
    target: u32,
}

impl Op {
    fn new(instruction: &BpInstruction, program: &BpProgram) -> Self {
        let mut op = Self { code: OTHER, width: 0, offset: instruction.offset as u32, value: 0, target: NO_TARGET };
        let BpOpcode::Known { code, .. } = instruction.opcode else { return op };
        op.width = read_op_u8(instruction);
        match code {
            0x00..=0x02 => (op.code, op.value) = (0x00, read_op_i32(instruction) as u32),
            0x04 => (op.code, op.value) = (code, read_op_u32(instruction)),
            0x06 => {
                let offset = read_op_u32(instruction);
                op.code = code;
                op.value = offset.wrapping_sub(Vm::program_parser_code_start(program));
                if op.value < Vm::program_target_code_size(program)
                    && let Some(&target) = program.labels.get(&offset)
                {
                    op.target = target as u32;
                }
            }
            0x15 if op.width > 5 => {}
            0x08..=0x0a | 0x10 | 0x14 | 0x15 | 0x20..=0x2b | 0x30..=0x35 | 0x38..=0x3a => op.code = code,
            _ => {}
        }
        op
    }
}

#[derive(Debug)]
pub(crate) struct SimpleCode {
    source: Arc<Vec<BpInstruction>>,
    ops: Box<[Op]>,
}

impl SimpleCode {
    fn new(program: &BpProgram) -> Self {
        Self {
            source: program.instructions.clone(),
            ops: program.instructions.iter().map(|i| Op::new(i, program)).collect(),
        }
    }
}

fn number(value: &Value) -> Option<i32> {
    match value {
        Value::Int(value) => Some(*value),
        Value::Ptr(value) => Some(*value as i32),
        _ => None,
    }
}

impl Vm {
    /// Runs at most `limit` simple instructions from the current position and
    /// returns how many. `record` keeps the last positions for error reports.
    pub(crate) fn run_simple(&mut self, limit: usize, record: bool) -> usize {
        let index = self.current_program;
        let Some(program) = self.programs.get(index) else { return 0 };
        if self.operand_slots.len() != OPERAND_STACK_CAPACITY || self.operand_slots_synced_len != self.stack.len() {
            return 0;
        }
        if self.simple_code.len() <= index {
            self.simple_code.resize_with(index + 1, || None);
        }
        let code = match self.simple_code[index].take() {
            Some(code) if Arc::ptr_eq(&code.source, &program.instructions) => code,
            _ => SimpleCode::new(program),
        };
        let steps = self.run_simple_code(index, &code.ops, limit, record);
        self.simple_code[index] = Some(code);
        steps
    }

    fn run_simple_code(&mut self, index: usize, ops: &[Op], limit: usize, record: bool) -> usize {
        let code_base = self.program_code_bases.get(index).copied().unwrap_or_default();
        let frame_tag = self.bp_frame_tag();
        let buffers = self.native_abi.has_7f_buffers();
        let mut guarded = None;
        let mut script = None;
        let mut owns_code = None;
        let mut pushed = (0, NO_TARGET);
        let mut trail = [0usize; 32];
        let mut pc = self.pc;
        let mut steps = 0;
        // `operand_slots` is the ring. `stack` gets the changed part at the
        // end, so that a loop around its wrap does not copy the ring.
        let mut slots = std::mem::take(&mut self.operand_slots);
        let mut sp = self.stack.len();
        let mut low = sp;
        while steps < limit {
            let Some(&op) = ops.get(pc) else { break };
            let mut next = pc + 1;
            let at = |n: usize| if sp >= n { sp - n } else { sp + OPERAND_STACK_CAPACITY - n };
            let operand = |n: usize| number(&slots[at(n)]);
            // The operands that the instruction takes, and if it gives one.
            let (taken, result) = match op.code {
                0x00 => (0, Some(Value::Int(op.value as i32))),
                0x04 => (0, Some(Value::Ptr(frame_tag | self.mem_ptr.saturating_sub(op.value)))),
                0x06 => {
                    let offset = code_base.wrapping_add(op.value);
                    pushed = (offset, op.target);
                    (0, Some(Value::Int(offset as i32)))
                }
                0x10 => (0, Some(Value::Int(self.mem_ptr as i32))),
                0x08 => {
                    let Some(ptr) = operand(1) else { break };
                    let Some(value) = self.read_simple(ptr as u32, op.width, buffers, &mut script) else { break };
                    (1, Some(Value::Int(value)))
                }
                0x09 | 0x0a => {
                    let (ptr, value) = if op.code == 0x09 { (2, 1) } else { (1, 2) };
                    let (Some(ptr), Some(_)) = (operand(ptr), operand(value)) else { break };
                    let value = slots[at(value)].clone();
                    if *guarded.get_or_insert_with(|| self.native_memory_guard_enabled())
                        || !self.write_simple(ptr as u32, op.width, &value)
                    {
                        break;
                    }
                    script = None;
                    (2, (op.code == 0x09).then_some(value))
                }
                0x14 | 0x15 => {
                    let Some(dest) = operand(1) else { break };
                    let take = if op.code == 0x14 {
                        if dest == 0 {
                            break;
                        }
                        true
                    } else {
                        let Some(value) = operand(2) else { break };
                        match op.width {
                            0 => value != 0,
                            1 => value == 0,
                            2 => value > 0,
                            3 => value >= 0,
                            4 => value <= 0,
                            _ => value < 0,
                        }
                    };
                    if take {
                        if pushed.0 == dest as u32
                            && pushed.1 != NO_TARGET
                            && *owns_code.get_or_insert_with(|| self.owns_code(index))
                        {
                            next = pushed.1 as usize;
                        } else {
                            let (program, offset) = self.resolve_code_target(index, dest as u32);
                            match self.jump_target_index(program, offset) {
                                Ok(target) if program == index => next = target,
                                _ => break,
                            }
                        }
                    }
                    (if op.code == 0x14 { 1 } else { 2 }, None)
                }
                0x28 | 0x3a => {
                    let Some(value) = operand(1) else { break };
                    (1, Some(Value::Int(if op.code == 0x28 { !value } else { (value == 0) as i32 })))
                }
                OTHER => break,
                code => {
                    let (Some(left), Some(right)) = (operand(2), operand(1)) else { break };
                    (2, Some(Value::Int(operator(code, left, right))))
                }
            };
            low = if sp >= taken { low.min(sp - taken) } else { 0 };
            sp = at(taken);
            if let Some(value) = result {
                slots[sp] = value;
                sp += 1;
                if sp == OPERAND_STACK_CAPACITY {
                    sp = 0;
                    low = 0;
                }
            }
            trail[steps % trail.len()] = pc;
            pc = next;
            steps += 1;
        }
        self.operand_slots = slots;
        if steps == 0 {
            return 0;
        }
        self.stack.truncate(low);
        self.stack.extend_from_slice(&self.operand_slots[low..sp]);
        self.pc = pc;
        self.operand_slots_synced_len = sp;
        self.thread.sync_operand_index(sp);
        let last = trail[(steps - 1) % trail.len()];
        self.thread.set_instruction_ips(ops[last].offset, ops.get(last + 1).unwrap_or(&ops[last]).offset);
        if record {
            for step in steps.saturating_sub(30)..steps {
                if self.recent_steps.len() >= 30 {
                    self.recent_steps.pop_front();
                }
                let at = trail[step % trail.len()];
                self.recent_steps.push_back((index, at, u64::from(ops[at].offset)));
            }
        }
        steps
    }

    /// No newer program covers the code of program `index`.
    fn owns_code(&self, index: usize) -> bool {
        let range = |index: usize| {
            let base = self.program_code_bases.get(index).copied().unwrap_or_default();
            (base, base.saturating_add(Self::program_target_code_size(&self.programs[index]).max(1)))
        };
        let (start, end) = range(index);
        (index + 1..self.programs.len()).map(range).all(|(from, to)| to <= start || from >= end)
    }

    /// `read_value` for a cell without a typed shadow. `script` keeps the
    /// address that `scenario_guarded_read_int` guards until the next write.
    fn read_simple(&self, ptr: u32, width: u8, buffers: bool, script: &mut Option<u32>) -> Option<i32> {
        let size = 1usize << width.min(2);
        let frame = ptr & 0x03ff_ffff;
        let start = if !buffers && !self.modern_pointer_tags && ptr >> 26 == 2 && frame + 4 <= CODE_WINDOW_OFFSET {
            LOCAL_MEMORY_BASE + frame
        } else {
            self.resolve_range(ptr, size).ok()?.start as u32
        };
        if width >= 2 {
            if !self.loaded_bcs_ranges.is_empty()
                && *script.get_or_insert_with(|| self.scenario_guarded_addr().unwrap_or(u32::MAX)) == start
            {
                return None;
            }
            if !self.mem_values.is_empty() && self.mem_values.contains_key(&self.value_key(ptr)) {
                return None;
            }
        }
        let bytes = self.memory.get(start as usize..start as usize + size)?;
        Some(match *bytes {
            [a] => i32::from(a as i8),
            [a, b] => i32::from(i16::from_le_bytes([a, b])),
            [a, b, c, d] => i32::from_le_bytes([a, b, c, d]),
            _ => return None,
        })
    }

    /// `write_value` for a number; false when it has to report an error.
    fn write_simple(&mut self, ptr: u32, width: u8, value: &Value) -> bool {
        let size = 1usize << width.min(2);
        let Ok(range) = self.resolve_write_range(ptr, size) else { return false };
        let start = self.value_key(ptr);
        let end = start.saturating_add(size as u32);
        // A string or a typed value in the cell needs more than the bytes.
        if self.mem_values.range(start..end).next().is_some()
            || self.guest_strings.range(..end).next_back().is_some_and(|(_, (string_end, _))| *string_end > start)
        {
            return self.write_value(ptr, width, value).is_ok();
        }
        self.memory[range].copy_from_slice(&value.as_i32().to_le_bytes()[..size]);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{TraceApi, VmRunOptions, VmStopReason, script::parse_bp_program};

    /// A repeatable stream of numbers.
    struct Dice(u64);

    impl Dice {
        fn below(&mut self, limit: u32) -> u32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            ((self.0 >> 32) as u32) % limit
        }
    }

    fn push(code: &mut Vec<u8>, value: u32) {
        code.push(0x02);
        code.extend(value.to_le_bytes());
    }

    /// A pushed code offset, and the place of its distance.
    fn push_target(code: &mut Vec<u8>) -> usize {
        code.extend([0x06, 0, 0]);
        code.len() - 2
    }

    fn set_target(code: &mut [u8], at: usize, target: usize) {
        let distance = target as i64 - (at as i64 - 1);
        code[at..at + 2].copy_from_slice(&i16::try_from(distance).unwrap().to_le_bytes());
    }

    /// The address of one of a few cells in the frame or in the shared memory.
    fn push_cell(code: &mut Vec<u8>, dice: &mut Dice, shared: u32) {
        let cell = dice.below(24);
        if dice.below(2) == 0 {
            code.extend([0x04, 64 + cell as u8, 0]);
        } else {
            push(code, shared + cell);
        }
    }

    /// A loop around random loads, stores, operators and short branches. Each
    /// turn leaves `kept` values on the stack.
    fn program(seed: u64, turns: u32, kept: usize, shared: u32) -> BpProgram {
        let mut dice = Dice(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        let counter = shared + 64;
        let mut code = Vec::new();
        let begin = code.len();
        let mut depth = 0;
        for _ in 0..120 {
            match dice.below(if depth < 2 { 3 } else { 9 }) {
                0 => {
                    let value = [dice.below(5), dice.below(u32::MAX), 0x8000_0000, u32::MAX][dice.below(4) as usize];
                    push(&mut code, value);
                    depth += 1;
                }
                1 => {
                    push_cell(&mut code, &mut dice, shared);
                    code.extend([0x08, dice.below(3) as u8]);
                    depth += 1;
                }
                2 => {
                    // Store a value; 0x09 keeps it on the stack.
                    push_cell(&mut code, &mut dice, shared);
                    code.extend([0x00, dice.below(256) as u8, 0x09, dice.below(3) as u8]);
                    depth += 1;
                }
                3 => {
                    push_cell(&mut code, &mut dice, shared);
                    code.extend([0x0a, dice.below(3) as u8]);
                    depth -= 1;
                }
                4 => code.push([0x28, 0x3a][dice.below(2) as usize]),
                5 => {
                    // A branch over a store.
                    let target = push_target(&mut code);
                    code.extend([0x15, dice.below(6) as u8]);
                    depth -= 1;
                    push(&mut code, dice.0 as u32);
                    push_cell(&mut code, &mut dice, shared);
                    code.extend([0x0a, 2]);
                    let end = code.len();
                    set_target(&mut code, target, end);
                }
                _ => {
                    let operators = [
                        0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x29, 0x2a, 0x2b, 0x30, 0x31, 0x32, 0x33,
                        0x34, 0x35, 0x38, 0x39,
                    ];
                    code.push(operators[dice.below(operators.len() as u32) as usize]);
                    depth -= 1;
                }
            }
        }
        while depth > kept {
            code.push(0x21);
            depth -= 1;
        }
        while depth < kept {
            code.extend([0x00, 7]);
            depth += 1;
        }
        // counter += 1, and back to the start while it is below `turns`.
        push(&mut code, counter);
        push(&mut code, counter);
        code.extend([0x08, 2, 0x00, 1, 0x20, 0x09, 2]);
        push(&mut code, turns);
        code.push(0x34);
        let target = push_target(&mut code);
        code.extend([0x15, 0]);
        set_target(&mut code, target, begin);
        code.extend([0x00, 99]);
        parse_bp_program(Some("simple".into()), &code)
    }

    /// The registers that the next instruction can see.
    fn registers(vm: &Vm) -> impl PartialEq + std::fmt::Debug {
        (vm.pc, vm.mem_ptr, vm.operand_slots_synced_len, vm.thread.current_opcode_ip())
    }

    fn compare(seed: u64, turns: u32, kept: usize) {
        let mut vms = [Vm::new(), Vm::new()];
        let shared = vms.each_mut().map(|vm| vm.alloc_heap(128))[0];
        let program = program(seed, turns, kept, shared);
        // A trace takes the general path. The step limits stop both at the
        // same places inside the loop.
        for (part, max_steps) in [1, 2, 37, 500, 1_000_000].into_iter().enumerate() {
            let reports = [false, true].map(|trace| {
                let vm = &mut vms[usize::from(trace)];
                let options = VmRunOptions { max_steps, trace, fail_on_stub: true, ..Default::default() };
                let report = if part == 0 { vm.run(&program, &mut TraceApi::default(), &options) } else { vm.run_loaded(&mut TraceApi::default(), &options) };
                (report.stop_reason, report.steps, report.pc)
            });
            assert_eq!(reports[0], reports[1], "seed {seed}, part {part}");
            assert_eq!(registers(&vms[0]), registers(&vms[1]), "seed {seed}, part {part}");
            assert!(vms[0].stack == vms[1].stack, "seed {seed}, part {part}: the stacks differ");
            assert!(vms[0].operand_slots == vms[1].operand_slots, "seed {seed}, part {part}: the rings differ");
            assert!(vms[0].memory[..] == vms[1].memory[..], "seed {seed}, part {part}: the memories differ");
            if part == 4 {
                assert_eq!(reports[0].0, VmStopReason::Completed, "seed {seed}");
            }
        }
        assert!(vms[0].simple_code.iter().any(Option::is_some), "the short path did not run");
        assert!(vms[1].simple_code.iter().all(Option::is_none), "the trace did not take the general path");
    }

    #[test]
    fn both_paths_leave_the_same_state() {
        for seed in 1..=60 {
            compare(seed, 40, 0);
        }
    }

    #[test]
    fn a_long_run_keeps_the_same_last_positions_as_single_steps() {
        let mut vms = [Vm::new(), Vm::new()];
        let shared = vms.each_mut().map(|vm| vm.alloc_heap(128))[0];
        let program = program(1, 40, 0, shared);
        let options = |max_steps| VmRunOptions { max_steps, fail_on_stub: true, ..Default::default() };
        vms[0].run(&program, &mut TraceApi::default(), &options(300));
        vms[1].run(&program, &mut TraceApi::default(), &options(1));
        for _ in 1..300 {
            vms[1].run_loaded(&mut TraceApi::default(), &options(1));
        }
        assert_eq!(registers(&vms[0]), registers(&vms[1]));
        assert_eq!(vms[0].recent_steps.len(), 30);
        assert_eq!(vms[0].recent_steps, vms[1].recent_steps);

        // Restarting either VM must release the previous program's instructions.
        let old = Arc::downgrade(&program.instructions);
        drop(program);
        let next = parse_bp_program(Some("next".into()), &[0x00, 1, 0x17]);
        for vm in &mut vms {
            vm.start(&next);
        }
        assert!(old.upgrade().is_none());
    }

    #[test]
    fn both_paths_agree_around_the_wrap_of_the_operand_ring() {
        for seed in 1..=4 {
            compare(seed, 1500, 3);
        }
    }
}
