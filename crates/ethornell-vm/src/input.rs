use crate::{
    NativeAbiProfile, NativeCallFrame, NativeOpcode, SysApi, Value, Vm, VmError, VmResult, native_call::opcodes,
};


impl Vm {
    /// Dispatch target-confirmed input opcodes through named call frames.
    ///
    /// These selector IDs come from the executable's real 0x80 function-pointer
    /// table, joined with the IDA/Hex-Rays database. In particular, 0x14/0x15
    /// are the two configuration writes; 0x18/0x19 are scoped registration
    /// operations and must never be treated as those writes.
    pub(super) fn dispatch_input_opcode<A: SysApi>(
        &mut self,
        api: &mut A,
        opcode: NativeOpcode,
    ) -> VmResult<Option<Value>> {
        if opcode == opcodes::SYS_QUERY_INPUT_CLASS_LEVEL && self.native_abi.variants.cursor_motion_1c {
            let args = self.take_dispatch_call_frame(opcode.group, opcode.id)?;
            let mut call = NativeCallFrame::new(opcodes::SYS_CONFIGURE_CURSOR_MOTION, args);
            return Ok(Some(api.call_sys(&mut call)?));
        }
        if (self.native_abi.system == NativeAbiProfile::WaveMaster2 || self.native_abi.variants.input_query_1b)
            && opcode == (NativeOpcode { group: 0x80, id: 0x1b })
        {
            return Ok(Some(Value::Int(api.query_input_event_bits(self.pop_int()?))));
        }
        if self.native_abi.system == NativeAbiProfile::WaveMaster && opcode.group == 0x80 {
            let result = match opcode.id {
                0x11 => {
                    let value = self.pop_int()?;
                    api.set_input_latched_state(value);
                    return Ok(Some(Value::None));
                }
                0x12 => {
                    let value = self.pop_int()?;
                    api.set_wave_master_left_button_polling(value != 0);
                    return Ok(Some(Value::None));
                }
                0x13 => {
                    api.clear_wave_master_input_records();
                    return Ok(Some(Value::None));
                }
                0x14 => Some(self.sum_input_descriptor_counts(api)?),
                // Build 265.5 at 41B1D0, 41B230 and 41B260 respectively.
                0x1a => {
                    let descriptor = self.pop_int()?;
                    let scope = self.pop_int()?;
                    Some(api.query_scoped_input_event(descriptor, scope))
                }
                0x1b => {
                    let scope = self.pop_int()?;
                    Some(api.query_input_event_bits(scope))
                }
                0x1c => {
                    let key = self.pop_int()?;
                    Some(i32::from(api.query_key_held(key)))
                }
                _ => None,
            };
            if let Some(value) = result {
                return Ok(Some(Value::Int(value)));
            }
        }
        match opcode {
            opcodes::SYS_RESET_INPUT_CONFIGURATION => {
                let mut call = self.input_call_frame(opcode)?;
                let value = call.pop_i32("value")?;
                call.require_consumed()?;
                api.reset_input_configuration(value);
                Ok(Some(Value::None))
            }
            opcodes::SYS_INPUT_MESSAGE_SERIAL => {
                let call = self.input_call_frame(opcode)?;
                call.require_consumed()?;
                Ok(Some(Value::Int(api.input_message_serial())))
            }
            opcodes::SYS_SET_INPUT_MASTER_GATE => {
                let mut call = self.input_call_frame(opcode)?;
                let value = call.pop_i32("value")?;
                call.require_consumed()?;
                api.set_input_master_gate(value);
                Ok(Some(Value::None))
            }
            opcodes::SYS_SET_INPUT_LATCHED_STATE => {
                let mut call = self.input_call_frame(opcode)?;
                let value = call.pop_i32("value")?;
                call.require_consumed()?;
                api.set_input_latched_state(value);
                Ok(Some(Value::None))
            }
            opcodes::SYS_SAMPLE_CONFIGURED_INPUT => {
                let call = self.input_call_frame(opcode)?;
                call.require_consumed()?;
                api.sample_configured_input();
                Ok(Some(Value::None))
            }
            opcodes::SYS_QUERY_CONFIGURED_INPUT_GATE => {
                let call = self.input_call_frame(opcode)?;
                call.require_consumed()?;
                Ok(Some(Value::Int(api.query_configured_input_gate())))
            }
            opcodes::SYS_REGISTER_INPUT_SCOPE => {
                let mut call = self.input_call_frame(opcode)?;
                let scope = call.pop_i32("scope")?;
                call.require_consumed()?;
                api.register_input_scope(scope);
                Ok(Some(Value::None))
            }
            opcodes::SYS_QUERY_AND_UNREGISTER_INPUT_SCOPE => {
                let mut call = self.input_call_frame(opcode)?;
                let scope = call.pop_i32("scope")?;
                call.require_consumed()?;
                api.query_and_unregister_input_scope(scope);
                Ok(Some(Value::None))
            }
            opcodes::SYS_QUERY_INPUT_EVENT_BITS => {
                let mut call = self.input_call_frame(opcode)?;
                let scope = call.pop_i32("scope")?;
                call.require_consumed()?;
                Ok(Some(Value::Int(api.query_input_event_bits(scope))))
            }
            opcodes::SYS_REGISTER_INPUT_CLASS_DESCRIPTORS => {
                let mut call = self.input_call_frame(opcode)?;
                let descriptor_ptr = call.pop_ptr("descriptors")?;
                let class_mask = call.pop_i32("class_mask")?;
                call.require_consumed()?;
                let descriptors = self.read_zero_terminated_input_descriptors(descriptor_ptr)?;
                // sub_46DFA0 accepts only these mutable class lists; anything
                // else is a script error in sub_4881C0.
                const MUTABLE_CLASSES: [u32; 10] = [
                    0x40, 0x80, 0x100, 0x200, 0x1000, 0x2000, 0x4000, 0x8000, 0x4000_0000,
                    0x8000_0000,
                ];
                if !MUTABLE_CLASSES.contains(&(class_mask as u32)) {
                    return Err(VmError::Runtime(format!(
                        "Sys80_1B input class {class_mask:#x} cannot be redefined"
                    )));
                }
                api.register_input_class_descriptors(class_mask, &descriptors);
                Ok(Some(Value::None))
            }
            opcodes::SYS_QUERY_INPUT_CLASS_LEVEL => {
                let mut call = self.input_call_frame(opcode)?;
                let class_mask = call.pop_i32("class_mask")?;
                call.require_consumed()?;
                Ok(Some(Value::Int(
                    api.query_input_descriptor_state(class_mask),
                )))
            }
            opcodes::SYS_QUERY_SCOPED_INPUT_EVENT => {
                let mut call = self.input_call_frame(opcode)?;
                let input_descriptor = call.pop_i32("input_descriptor")?;
                let scope = call.pop_i32("scope")?;
                call.require_consumed()?;
                Ok(Some(Value::Int(
                    api.query_scoped_input_event(input_descriptor, scope),
                )))
            }
            _ => Ok(None),
        }
    }

    pub(super) fn sum_input_descriptor_counts<A: SysApi>(&mut self, api: &mut A) -> VmResult<i32> {
        let descriptors = self.pop_ptr()?;
        let mut total = 0i32;
        if descriptors != 0 {
            let start = self.memory_addr(descriptors) as usize;
            if start >= self.memory.len() {
                return Err(VmError::MemoryOutOfBounds {
                    addr: self.memory_addr(descriptors),
                    size: 4,
                });
            }
            let max_entries = (self.memory.len() - start) / 4;
            let mut terminated = false;
            for index in 0..max_entries {
                let descriptor = self
                    .read_int(descriptors.wrapping_add((index as u32).wrapping_mul(4)), 2)?
                    as i32;
                if descriptor == 0 {
                    terminated = true;
                    break;
                }
                total = total.wrapping_add(api.peek_input_state(descriptor));
            }
            if !terminated {
                return Err(VmError::Runtime(
                    "Input descriptor array is not zero terminated".into(),
                ));
            }
        }
        Ok(total)
    }

    fn read_zero_terminated_input_descriptors(&self, ptr: u32) -> VmResult<Vec<i32>> {
        let base = self.memory_addr(ptr) as usize;
        let mut descriptors = Vec::new();
        for index in 0..16usize {
            let offset = base.saturating_add(index.saturating_mul(4));
            let bytes = self
                .memory
                .get(offset..offset.saturating_add(4))
                .ok_or_else(|| {
                    VmError::Runtime(format!(
                        "Sys80_1B descriptor array 0x{ptr:08X} is outside VM memory"
                    ))
                })?;
            let value = i32::from_le_bytes(bytes.try_into().expect("four-byte descriptor"));
            if value == 0 {
                return Ok(descriptors);
            }
            descriptors.push(value);
        }
        Err(VmError::Runtime(
            "Sys80_1B descriptor array exceeds the target limit of 15 entries".into(),
        ))
    }

    fn input_call_frame(&mut self, opcode: NativeOpcode) -> VmResult<NativeCallFrame> {
        let args = self.take_dispatch_call_frame(opcode.group, opcode.id)?;
        Ok(NativeCallFrame::new(opcode, args))
    }
}
