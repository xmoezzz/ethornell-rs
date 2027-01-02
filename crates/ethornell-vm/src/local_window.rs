//! Compact snapshots of idle threads' fixed data/code windows.
//! Dirty spans are retained; every byte outside them is zero when restored,
//! including bytes cleared after a write.

const REGION_BYTES: usize = super::CODE_WINDOW_OFFSET as usize;
const CODE_BYTES: usize = super::CODE_WINDOW_SIZE as usize;
const REGION_LIMITS: [usize; 2] = [REGION_BYTES, CODE_BYTES];
const WINDOW_BYTES: usize = super::HEAP_OFFSET_BASE as usize;
const MAX_REGION_SPANS: usize = 16;
const NARROW_ABOVE: usize = 256 * 1024;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct RegionSpans {
    ranges: [[usize; 2]; MAX_REGION_SPANS],
    len: usize,
    needs_scan: bool,
}

impl RegionSpans {
    fn prefix(end: usize) -> Self {
        let mut spans = Self::default();
        if end != 0 {
            spans.ranges[0] = [0, end];
            spans.len = 1;
            spans.needs_scan = true;
        }
        spans
    }

    fn full(limit: usize) -> Self {
        Self::prefix(limit)
    }

    fn as_slice(&self) -> &[[usize; 2]] {
        &self.ranges[..self.len]
    }

    fn end(&self) -> usize {
        self.as_slice().last().map_or(0, |range| range[1])
    }

    pub(crate) fn byte_len(&self) -> usize {
        self.as_slice()
            .iter()
            .map(|range| range[1] - range[0])
            .sum()
    }

    fn insert(&mut self, start: usize, end: usize, limit: usize) {
        let start = start.min(limit);
        let end = end.min(limit);
        if start >= end {
            return;
        }
        if self
            .as_slice()
            .iter()
            .any(|range| range[0] <= start && end <= range[1])
        {
            // A broad write may clear whole pages even within an existing
            // span. Small writes leave its bounds useful.
            if end - start > NARROW_ABOVE {
                self.needs_scan = true;
            }
            return;
        }
        self.needs_scan = true;
        let mut merged_start = start;
        let mut merged_end = end;
        let mut first = 0;
        while first < self.len && self.ranges[first][1] < merged_start {
            first += 1;
        }
        let mut last = first;
        while last < self.len && self.ranges[last][0] <= merged_end {
            merged_start = merged_start.min(self.ranges[last][0]);
            merged_end = merged_end.max(self.ranges[last][1]);
            last += 1;
        }
        if first == last {
            if self.len == MAX_REGION_SPANS {
                *self = Self::prefix(self.end().max(end));
                return;
            }
            if first < self.len {
                self.ranges.copy_within(first..self.len, first + 1);
            }
            self.len += 1;
        } else {
            self.ranges.copy_within(last..self.len, first + 1);
            self.len -= last - first - 1;
        }
        self.ranges[first] = [merged_start, merged_end];
    }
}

#[cfg(not(target_os = "vita"))]
static ZERO_PAGE: [u8; 4096] = [0; 4096];

/// Process memory with conservative tracking for the active thread's two local
/// regions. Indexed writes extend only the affected spans. Unrestricted Vec
/// mutation marks both regions fully dirty for compatibility with direct host
/// writes without requiring callers to remember a separate dirty notification.
#[derive(Debug, Default, Clone)]
pub struct VmMemory {
    bytes: Vec<u8>,
    local_bounds: [usize; 2],
    local_spans: [RegionSpans; 2],
    /// The snapshot that the active thread resumed from. It follows the
    /// process memory, so that idle windows stay compact without an allocation
    /// at each handover. Its code part is still right while `code_written` is
    /// false.
    resumed: LocalWindow,
    code_written: bool,
}

impl From<Vec<u8>> for VmMemory {
    fn from(bytes: Vec<u8>) -> Self {
        Self {
            bytes,
            local_bounds: REGION_LIMITS,
            local_spans: [
                RegionSpans::full(REGION_BYTES),
                RegionSpans::full(CODE_BYTES),
            ],
            resumed: LocalWindow::default(),
            code_written: true,
        }
    }
}

impl VmMemory {
    // The VM constructors pass only a zero-filled or empty process buffer.
    pub(crate) fn from_zeroed(bytes: Vec<u8>) -> Self {
        Self {
            bytes,
            local_bounds: [0, 0],
            local_spans: [RegionSpans::default(); 2],
            resumed: LocalWindow::default(),
            code_written: true,
        }
    }
}

impl std::ops::Deref for VmMemory {
    type Target = Vec<u8>;
    fn deref(&self) -> &Self::Target {
        &self.bytes
    }
}
impl std::ops::DerefMut for VmMemory {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.local_bounds = REGION_LIMITS;
        self.local_spans = [
            RegionSpans::full(REGION_BYTES),
            RegionSpans::full(CODE_BYTES),
        ];
        self.code_written = true;
        &mut self.bytes
    }
}
impl<I: std::slice::SliceIndex<[u8]>> std::ops::Index<I> for VmMemory {
    type Output = I::Output;
    fn index(&self, index: I) -> &Self::Output {
        &self.bytes[index]
    }
}
impl<I: std::slice::SliceIndex<[u8]>> std::ops::IndexMut<I> for VmMemory {
    fn index_mut(&mut self, index: I) -> &mut Self::Output {
        let base = self.bytes.as_ptr() as usize;
        let output = &mut self.bytes[index];
        let start = std::ptr::from_mut(output).cast::<u8>() as usize - base;
        let end = start + std::mem::size_of_val(output);
        for region in 0..2 {
            let base =
                super::LOCAL_MEMORY_BASE as usize + if region == 0 { 0 } else { REGION_BYTES };
            let limit = REGION_LIMITS[region];
            if start < base + limit && end > base {
                let from = start.saturating_sub(base).min(limit);
                let to = end.saturating_sub(base).min(limit);
                self.local_bounds[region] = self.local_bounds[region].max(to);
                self.local_spans[region].insert(from, to, limit);
                self.code_written |= region == 1;
            }
        }
        output
    }
}
impl VmMemory {
    /// Parks the active thread's window in `window` and resumes the thread
    /// that `window` holds.
    pub(crate) fn exchange_local(&mut self, window: &mut LocalWindow) {
        let outgoing = self.local_spans();
        let incoming = window.spans();
        let mut resumed = std::mem::take(&mut self.resumed);
        let code_written = self.code_written;
        let local = super::LOCAL_MEMORY_BASE as usize..super::HEAP_MEMORY_BASE;
        window.exchange_resumed(&mut self.bytes[local], &mut resumed, code_written, outgoing);
        self.set_local_spans(incoming);
        self.resumed = resumed;
        self.code_written = false;
    }
    #[cfg(test)]
    pub(crate) fn resumed_capacity(&self) -> usize {
        self.resumed.bytes.capacity()
    }
    pub(crate) fn mark_written_range(&mut self, start: usize, end: usize) {
        if start >= end {
            return;
        }
        for region in 0..2 {
            let base =
                super::LOCAL_MEMORY_BASE as usize + if region == 0 { 0 } else { REGION_BYTES };
            let limit = REGION_LIMITS[region];
            if start < base + limit && end > base {
                let from = start.saturating_sub(base).min(limit);
                let to = end.saturating_sub(base).min(limit);
                self.local_bounds[region] = self.local_bounds[region].max(to);
                self.local_spans[region].insert(from, to, limit);
                self.code_written |= region == 1;
            }
        }
    }
    pub fn copy_within(&mut self, src: std::ops::Range<usize>, dest: usize) {
        let len = src.end.saturating_sub(src.start);
        self.bytes.copy_within(src, dest);
        self.mark_written_range(dest, dest.saturating_add(len));
    }
    pub fn resize(&mut self, len: usize, value: u8) {
        let old_len = self.bytes.len();
        // Growing with zero bytes leaves every byte outside existing dirty spans zero.
        if len != old_len
            && !(len > old_len && value == 0)
            && len.min(old_len) < super::HEAP_MEMORY_BASE
            && len.max(old_len) > super::LOCAL_MEMORY_BASE as usize
        {
            self.local_bounds = REGION_LIMITS;
            self.local_spans = [
                RegionSpans::full(REGION_BYTES),
                RegionSpans::full(CODE_BYTES),
            ];
            self.code_written = true;
        }
        self.bytes.resize(len, value);
    }
    pub(crate) fn local_bounds(&self) -> [usize; 2] {
        self.local_bounds
    }
    pub(crate) fn local_spans(&self) -> [RegionSpans; 2] {
        self.local_spans
    }
    pub(crate) fn set_local_bounds(&mut self, bounds: [usize; 2]) {
        self.local_bounds = bounds;
        self.local_spans = [
            RegionSpans::prefix(bounds[0]),
            RegionSpans::prefix(bounds[1]),
        ];
    }
    pub(crate) fn set_local_spans(&mut self, spans: [RegionSpans; 2]) {
        self.local_bounds = [spans[0].end(), spans[1].end()];
        self.local_spans = spans;
    }
    pub(crate) fn into_vec(self) -> Vec<u8> {
        self.bytes
    }
}

#[derive(Debug, Default, Clone)]
pub(crate) struct LocalWindow {
    bytes: Vec<u8>,
    data_len: usize,
    data_spans: RegionSpans,
    code_spans: RegionSpans,
}

#[cfg(not(target_os = "vita"))]
fn nonzero_prefix(bytes: &[u8]) -> usize {
    let mut end = bytes.len();
    // Slice equality uses the platform's bulk comparison instead of scanning
    // the unused megabytes one byte at a time on the Vita CPU.
    for page in bytes.rchunks(ZERO_PAGE.len()) {
        if page != &ZERO_PAGE[..page.len()] {
            return end - page.len() + page.iter().rposition(|&b| b != 0).unwrap() + 1;
        }
        end -= page.len();
    }
    0
}

// VitaSDK's generic memcmp walks zero tails very slowly. Test an entire
// 32-byte block with word ORs instead, without calling libc or reading beyond
// the slice. Snapshots still find the exact last nonzero byte.
#[cfg(any(target_os = "vita", test))]
fn nonzero_prefix_words(bytes: &[u8]) -> usize {
    let mut end = bytes.len();
    let mut blocks = bytes.rchunks_exact(32);
    for block in &mut blocks {
        let words = unsafe { std::ptr::read_unaligned(block.as_ptr().cast::<[u32; 8]>()) };
        if words.into_iter().fold(0, |sum, word| sum | word) != 0 {
            return end - 32 + block.iter().rposition(|&byte| byte != 0).unwrap() + 1;
        }
        end -= 32;
    }
    blocks
        .remainder()
        .iter()
        .rposition(|&byte| byte != 0)
        .map_or(0, |index| index + 1)
}
#[cfg(target_os = "vita")]
fn nonzero_prefix(bytes: &[u8]) -> usize {
    nonzero_prefix_words(bytes)
}

fn nonzero_spans(bytes: &[u8]) -> RegionSpans {
    const PAGE: usize = 4096;
    let mut spans = RegionSpans::default();
    let mut run_start = None;
    let mut run_end = 0usize;
    for (page_index, page) in bytes.chunks(PAGE).enumerate() {
        let start = page_index * PAGE;
        let end = nonzero_prefix(page);
        if end != 0 {
            if run_start.is_none() {
                run_start = Some(start + page.iter().position(|&byte| byte != 0).unwrap_or(0));
            }
            run_end = start + end;
        } else if let Some(begin) = run_start.take() {
            spans.insert(begin, run_end, bytes.len());
        }
    }
    if let Some(begin) = run_start {
        spans.insert(begin, run_end, bytes.len());
    }
    if spans.len == 1 && spans.ranges[0][0] < PAGE {
        spans = RegionSpans::prefix(spans.end());
    }
    spans.needs_scan = false;
    spans
}

/// Narrows marks over 256 KiB to the nonzero pages inside them. Bytes outside
/// the marks are zero already, so the bytes outside the result are too.
fn narrow_spans(region: &[u8], mut spans: RegionSpans) -> RegionSpans {
    if !spans.needs_scan {
        return spans;
    }
    spans.needs_scan = false;
    let marked_bytes = spans.byte_len();
    if marked_bytes <= NARROW_ABOVE {
        return spans;
    }
    let mut narrowed = RegionSpans::default();
    for &[start, end] in spans.as_slice() {
        for &[from, to] in nonzero_spans(&region[start..end]).as_slice() {
            narrowed.insert(start + from, start + to, region.len());
        }
    }
    // Combining more than MAX_REGION_SPANS runs may fold them into a prefix
    // covering unmarked gaps. Keep the original marks if that grows the copy.
    if narrowed.byte_len() < marked_bytes {
        narrowed.needs_scan = false;
        narrowed
    } else {
        spans
    }
}

#[cfg(debug_assertions)]
fn assert_zero_outside_spans(bytes: &[u8], spans: &RegionSpans) {
    let mut position = 0;
    for &[start, end] in spans.as_slice() {
        debug_assert!(bytes[position..start].iter().all(|&byte| byte == 0));
        position = end;
    }
    debug_assert!(bytes[position..].iter().all(|&byte| byte == 0));
}

/// Clears the bytes of `old` that `new` does not cover.
fn clear_outside(region: &mut [u8], old: &RegionSpans, new: &RegionSpans) {
    for &[mut start, end] in old.as_slice() {
        for &[from, to] in new.as_slice() {
            if to <= start || from >= end {
                continue;
            }
            if from > start {
                region[start..from].fill(0);
            }
            start = to;
        }
        if start < end {
            region[start..end].fill(0);
        }
    }
}

fn append_spans(target: &mut Vec<u8>, source: &[u8], spans: &RegionSpans) {
    for &[start, end] in spans.as_slice() {
        target.extend_from_slice(&source[start..end]);
    }
}

fn restore_region(destination: &mut [u8], spans: &RegionSpans, packed: &[u8], cursor: &mut usize) {
    let mut position = 0;
    for &[start, end] in spans.as_slice() {
        debug_assert!(position <= start && start < end && end <= destination.len());
        destination[position..start].fill(0);
        let len = end - start;
        destination[start..end].copy_from_slice(&packed[*cursor..*cursor + len]);
        *cursor += len;
        position = end;
    }
    destination[position..].fill(0);
}

impl LocalWindow {
    pub(crate) fn from_code(code: &[u8]) -> Self {
        let code = &code[..code.len().min(CODE_BYTES)];
        let code_len = nonzero_prefix(code);
        Self {
            bytes: code[..code_len].to_vec(),
            data_len: 0,
            data_spans: RegionSpans::default(),
            code_spans: RegionSpans::prefix(code_len),
        }
    }

    pub(crate) fn from_dense(mut bytes: Vec<u8>) -> Self {
        debug_assert_eq!(bytes.len(), WINDOW_BYTES);
        let data_spans = nonzero_spans(&bytes[..REGION_BYTES]);
        let code_spans = nonzero_spans(&bytes[REGION_BYTES..]);
        let data_prefix = data_spans.len <= 1
            && data_spans
                .as_slice()
                .first()
                .is_none_or(|range| range[0] == 0);
        let code_prefix = code_spans.len <= 1
            && code_spans
                .as_slice()
                .first()
                .is_none_or(|range| range[0] == 0);
        if data_prefix && code_prefix {
            let data_len = data_spans.byte_len();
            let code_len = code_spans.byte_len();
            bytes.copy_within(REGION_BYTES..REGION_BYTES + code_len, data_len);
            bytes.truncate(data_len + code_len);
            let mut window = Self {
                bytes,
                data_len,
                data_spans,
                code_spans,
            };
            window.release_slack();
            return window;
        }
        let mut packed = Vec::with_capacity(data_spans.byte_len() + code_spans.byte_len());
        append_spans(&mut packed, &bytes[..REGION_BYTES], &data_spans);
        let data_len = packed.len();
        append_spans(&mut packed, &bytes[REGION_BYTES..], &code_spans);
        let mut window = Self {
            bytes: packed,
            data_len,
            data_spans,
            code_spans,
        };
        window.release_slack();
        window
    }

    pub(crate) fn capture(&mut self, source: &[u8]) {
        debug_assert_eq!(source.len(), WINDOW_BYTES);
        let data_spans = nonzero_spans(&source[..REGION_BYTES]);
        let code_spans = nonzero_spans(&source[REGION_BYTES..]);
        self.bytes.clear();
        append_spans(&mut self.bytes, &source[..REGION_BYTES], &data_spans);
        self.data_len = self.bytes.len();
        append_spans(&mut self.bytes, &source[REGION_BYTES..], &code_spans);
        self.data_spans = data_spans;
        self.code_spans = code_spans;
        self.release_slack();
    }

    /// Exchange compact snapshots directly in the live window. Outgoing dirty
    /// spans cover every possibly nonzero byte, so only those ranges need to be
    /// cleared before restoring incoming spans. No full-window staging image or
    /// final full-window copy is needed.
    pub(crate) fn exchange(&mut self, live: &mut [u8], scratch: &mut Vec<u8>) {
        self.exchange_bounded(live, scratch, REGION_LIMITS);
    }

    pub(crate) fn spans(&self) -> [RegionSpans; 2] {
        [self.data_spans, self.code_spans]
    }

    pub(crate) fn exchange_bounded(
        &mut self,
        live: &mut [u8],
        scratch: &mut Vec<u8>,
        bounds: [usize; 2],
    ) {
        debug_assert_eq!(live.len(), WINDOW_BYTES);
        let data_spans = nonzero_spans(&live[..bounds[0]]);
        let code_spans = nonzero_spans(&live[REGION_BYTES..REGION_BYTES + bounds[1]]);
        let mut resumed = Self { bytes: std::mem::take(scratch), ..Self::default() };
        self.exchange_exact(live, &mut resumed, [data_spans, code_spans]);
        *scratch = resumed.bytes;
    }

    #[cfg(test)]
    pub(crate) fn exchange_spanned(
        &mut self,
        live: &mut [u8],
        scratch: &mut Vec<u8>,
        outgoing: [RegionSpans; 2],
    ) {
        let mut resumed = Self { bytes: std::mem::take(scratch), ..Self::default() };
        self.exchange_resumed(live, &mut resumed, true, outgoing);
        *scratch = resumed.bytes;
    }

    /// `resumed` is the snapshot that the active thread resumed from. It gives
    /// its buffer, and its code unless `code_written`, to the new snapshot, and
    /// takes the snapshot of the thread that resumes now.
    fn exchange_resumed(
        &mut self,
        live: &mut [u8],
        resumed: &mut Self,
        code_written: bool,
        outgoing: [RegionSpans; 2],
    ) {
        debug_assert_eq!(live.len(), WINDOW_BYTES);
        // A whole-buffer borrow (DerefMut, resize) marks a region fully dirty,
        // and the parked spans become the live marks again when the thread
        // resumes, so every later switch of that thread would copy, clear and
        // restore the whole 12 MiB window. Large marks are narrowed to the
        // pages in use, scanning only inside them. Scanned marks remain
        // reusable when the thread resumes, even if they are still large.
        let data = narrow_spans(&live[..REGION_BYTES], outgoing[0]);
        if code_written || resumed.code_spans != outgoing[1] {
            let code = narrow_spans(&live[REGION_BYTES..], outgoing[1]);
            self.exchange_exact(live, resumed, [data, code]);
            return;
        }
        debug_assert!(resumed.code_matches(&live[REGION_BYTES..]));
        let data_len = data.byte_len();
        if data_len != resumed.data_len {
            resumed.bytes.splice(..resumed.data_len, std::iter::repeat_n(0, data_len));
        }
        let mut cursor = 0;
        for &[start, end] in data.as_slice() {
            resumed.bytes[cursor..cursor + end - start].copy_from_slice(&live[start..end]);
            cursor += end - start;
        }
        resumed.data_len = data_len;
        resumed.data_spans = data;
        self.resume(live, [data, outgoing[1]]);
        std::mem::swap(self, resumed);
    }

    fn code_matches(&self, code: &[u8]) -> bool {
        let mut cursor = self.data_len;
        self.code_spans.as_slice().iter().all(|&[start, end]| {
            cursor += end - start;
            self.bytes[cursor + start - end..cursor] == code[start..end]
        })
    }

    /// Copies the spans of the active thread into the buffer of `resumed`.
    fn exchange_exact(&mut self, live: &mut [u8], resumed: &mut Self, outgoing: [RegionSpans; 2]) {
        debug_assert_eq!(live.len(), WINDOW_BYTES);
        resumed.bytes.clear();
        append_spans(&mut resumed.bytes, &live[..REGION_BYTES], &outgoing[0]);
        resumed.data_len = resumed.bytes.len();
        append_spans(&mut resumed.bytes, &live[REGION_BYTES..], &outgoing[1]);
        [resumed.data_spans, resumed.code_spans] = outgoing;
        resumed.release_slack();
        self.resume(live, outgoing);
        std::mem::swap(self, resumed);
    }

    /// Writes this snapshot over a window whose nonzero bytes are in `outgoing`.
    fn resume(&self, live: &mut [u8], outgoing: [RegionSpans; 2]) {
        // The incoming spans overwrite most of the outgoing ones.
        clear_outside(&mut live[..REGION_BYTES], &outgoing[0], &self.data_spans);
        clear_outside(&mut live[REGION_BYTES..], &outgoing[1], &self.code_spans);
        let mut cursor = 0;
        for &[start, end] in self.data_spans.as_slice() {
            let len = end - start;
            live[start..end].copy_from_slice(&self.bytes[cursor..cursor + len]);
            cursor += len;
        }
        debug_assert_eq!(cursor, self.data_len);
        for &[start, end] in self.code_spans.as_slice() {
            let len = end - start;
            live[REGION_BYTES + start..REGION_BYTES + end]
                .copy_from_slice(&self.bytes[cursor..cursor + len]);
            cursor += len;
        }
        debug_assert_eq!(cursor, self.bytes.len());
        #[cfg(debug_assertions)]
        {
            assert_zero_outside_spans(&live[..REGION_BYTES], &self.data_spans);
            assert_zero_outside_spans(&live[REGION_BYTES..], &self.code_spans);
        }
    }

    pub(crate) fn restore(&self, destination: &mut [u8]) {
        debug_assert_eq!(destination.len(), WINDOW_BYTES);
        let mut cursor = 0;
        restore_region(
            &mut destination[..REGION_BYTES],
            &self.data_spans,
            &self.bytes,
            &mut cursor,
        );
        restore_region(
            &mut destination[REGION_BYTES..],
            &self.code_spans,
            &self.bytes,
            &mut cursor,
        );
        debug_assert_eq!(cursor, self.bytes.len());
    }

    pub(crate) fn as_mut_slice(&mut self) -> &mut [u8] {
        let data_prefix = self.data_spans.len <= 1
            && self
                .data_spans
                .as_slice()
                .first()
                .is_none_or(|range| range[0] == 0);
        let code_prefix = self.code_spans.len <= 1
            && self
                .code_spans
                .as_slice()
                .first()
                .is_none_or(|range| range[0] == 0);
        if data_prefix && code_prefix {
            let code_len = self.bytes.len() - self.data_len;
            self.bytes.resize(WINDOW_BYTES, 0);
            self.bytes
                .copy_within(self.data_len..self.data_len + code_len, REGION_BYTES);
            self.bytes[self.data_len..REGION_BYTES].fill(0);
            self.bytes[REGION_BYTES + code_len..].fill(0);
        } else {
            let mut dense = vec![0; WINDOW_BYTES];
            self.restore(&mut dense);
            self.bytes = dense;
        }
        self.data_len = REGION_BYTES;
        self.data_spans = RegionSpans::full(REGION_BYTES);
        self.code_spans = RegionSpans::full(CODE_BYTES);
        &mut self.bytes
    }

    fn release_slack(&mut self) {
        if self.bytes.capacity() > self.bytes.len().saturating_mul(2).saturating_add(16 * 1024) {
            self.bytes.shrink_to_fit();
        }
    }

    #[cfg(test)]
    pub(crate) fn byte(&self, offset: usize) -> u8 {
        if offset < REGION_BYTES {
            let mut packed = 0;
            for &[start, end] in self.data_spans.as_slice() {
                if (start..end).contains(&offset) {
                    return self.bytes[packed + offset - start];
                }
                packed += end - start;
            }
            0
        } else {
            let offset = offset - REGION_BYTES;
            let mut packed = self.data_len;
            for &[start, end] in self.code_spans.as_slice() {
                if (start..end).contains(&offset) {
                    return self.bytes[packed + offset - start];
                }
                packed += end - start;
            }
            0
        }
    }

    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexed_writes_bound_scans_and_unrestricted_mutation_invalidates_bounds() {
        let mut live = VmMemory::from(vec![0; super::super::INITIAL_MEMORY_SIZE]);
        live.set_local_bounds([0, 0]);
        let base = super::super::LOCAL_MEMORY_BASE as usize;
        live[0..16].fill(255);
        assert_eq!(live.local_bounds(), [0, 0]);
        live[base + 5] = 7;
        live[base + REGION_BYTES + 11..base + REGION_BYTES + 15].copy_from_slice(&[1, 2, 3, 4]);
        assert_eq!(live.local_bounds(), [6, 15]);
        let _ = live[base + WINDOW_BYTES - 1];
        assert_eq!(live.local_bounds(), [6, 15]);
        let mut saved = LocalWindow::default();
        let mut scratch = Vec::new();
        let bounds = live.local_bounds();
        saved.exchange_bounded(&mut live[base..base + WINDOW_BYTES], &mut scratch, bounds);
        live.set_local_bounds([0, 0]);
        assert_eq!(saved.byte(5), 7);
        assert_eq!(saved.byte(REGION_BYTES + 14), 4);
        assert!(
            live[base..base + WINDOW_BYTES]
                .iter()
                .all(|&byte| byte == 0)
        );
        // get_mut goes through DerefMut, conservatively covering arbitrary
        // host changes through a Vec or mutable slice.
        *live.get_mut(base + WINDOW_BYTES - 1).unwrap() = 99;
        assert_eq!(live.local_bounds(), REGION_LIMITS);
        let bounds = live.local_bounds();
        saved.exchange_bounded(&mut live[base..base + WINDOW_BYTES], &mut scratch, bounds);
        assert_eq!(saved.byte(WINDOW_BYTES - 1), 99);
        assert_eq!(live[base + 5], 7);
        assert_eq!(live[base + WINDOW_BYTES - 1], 0);
    }

    #[test]
    fn sparse_low_and_top_ranges_round_trip_through_handover() {
        let mut live = VmMemory::from_zeroed(vec![0; super::super::INITIAL_MEMORY_SIZE]);
        let base = super::super::LOCAL_MEMORY_BASE as usize;
        live[base + 4..base + 12].copy_from_slice(b"rootdata");
        live[base + REGION_BYTES - 64] = 0x11;
        live[base + REGION_BYTES + 8..base + REGION_BYTES + 16].copy_from_slice(b"rootcode");
        live[base + WINDOW_BYTES - 32] = 0x22;
        let ranges = live.local_spans();
        assert_eq!(
            ranges[0].as_slice(),
            &[[4, 12], [REGION_BYTES - 64, REGION_BYTES - 63]]
        );
        assert_eq!(
            ranges[1].as_slice(),
            &[[8, 16], [CODE_BYTES - 32, CODE_BYTES - 31]]
        );

        let mut idle = LocalWindow::default();
        let mut scratch = Vec::new();
        let incoming = idle.spans();
        idle.exchange_spanned(&mut live[base..base + WINDOW_BYTES], &mut scratch, ranges);
        live.set_local_spans(incoming);
        assert!(idle.bytes.len() < 64);
        assert!(
            live[base..base + WINDOW_BYTES]
                .iter()
                .all(|&byte| byte == 0)
        );

        let incoming = idle.spans();
        let empty_ranges = live.local_spans();
        idle.exchange_spanned(
            &mut live[base..base + WINDOW_BYTES],
            &mut scratch,
            empty_ranges,
        );
        live.set_local_spans(incoming);
        assert_eq!(&live[base + 4..base + 12], b"rootdata");
        assert_eq!(live[base + REGION_BYTES - 64], 0x11);
        assert_eq!(
            &live[base + REGION_BYTES + 8..base + REGION_BYTES + 16],
            b"rootcode"
        );
        assert_eq!(live[base + WINDOW_BYTES - 32], 0x22);
    }
    #[test]
    fn word_scan_matches_byte_scan_for_unaligned_slices_and_partial_blocks() {
        let mut bytes = vec![0; 300];
        for offset in 0..8 {
            for len in 0..256 {
                assert_eq!(nonzero_prefix_words(&bytes[offset..offset + len]), 0);
                for index in 0..len {
                    bytes[offset + index] = 128;
                    assert_eq!(
                        nonzero_prefix_words(&bytes[offset..offset + len]),
                        index + 1
                    );
                    bytes[offset + index] = 0;
                }
            }
        }
    }

    #[test]
    fn interval_insert_merges_adjacent_overlapping_and_contained_ranges() {
        let mut spans = RegionSpans::default();
        spans.insert(10, 20, REGION_BYTES);
        spans.insert(0, 10, REGION_BYTES);
        spans.insert(15, 30, REGION_BYTES);
        spans.insert(12, 18, REGION_BYTES);
        assert_eq!(spans.as_slice(), &[[0, 30]]);
    }

    #[test]
    fn span_overflow_falls_back_to_a_safe_prefix() {
        let mut spans = RegionSpans::default();
        for index in 0..=MAX_REGION_SPANS {
            spans.insert(index * 2, index * 2 + 1, REGION_BYTES);
        }
        assert_eq!(spans.as_slice(), &[[0, MAX_REGION_SPANS * 2 + 1]]);
    }
    #[test]
    fn idle_window_keeps_both_regions_and_cleared_tails() {
        let mut original = vec![0; WINDOW_BYTES];
        original[0] = 1;
        original[4096] = 2;
        original[REGION_BYTES + 33] = 3;
        let mut window = LocalWindow::from_dense(original.clone());
        assert_eq!(window.bytes.len(), 4097 + 34);
        assert_eq!(&window.bytes[..4097], &original[..4097]);
        assert_eq!(
            &window.bytes[4097..],
            &original[REGION_BYTES..REGION_BYTES + 34]
        );
        assert!(window.bytes.capacity() < 16 * 1024);
        let mut restored = vec![0xff; WINDOW_BYTES];
        window.restore(&mut restored);
        assert_eq!(original, restored);
        original[4096] = 0;
        original[REGION_BYTES + 33] = 0;
        window.capture(&original);
        assert_eq!(window.bytes, [1]);
        window.restore(&mut restored);
        assert_eq!(original, restored);
    }

    #[test]
    fn exchanges_clear_only_old_tails_and_preserve_both_windows() {
        let mut a = vec![0; WINDOW_BYTES];
        let mut b = vec![0; WINDOW_BYTES];
        for (offset, value) in [(0, 1), (4096, 2), (REGION_BYTES + 50, 3)] {
            a[offset] = value;
        }
        for (offset, value) in [(77, 4), (REGION_BYTES - 1, 5), (WINDOW_BYTES - 1, 6)] {
            b[offset] = value;
        }
        let mut saved = LocalWindow::from_dense(a.clone());
        let mut live = b.clone();
        let mut scratch = Vec::new();
        for i in 0..20 {
            saved.exchange(&mut live, &mut scratch);
            assert_eq!(&live, if i % 2 == 0 { &a } else { &b });
            let mut other = vec![255; WINDOW_BYTES];
            saved.restore(&mut other);
            assert_eq!(&other, if i % 2 == 0 { &b } else { &a });
        }
    }

    #[test]
    fn child_borrowing_and_last_byte_writes_round_trip() {
        let mut window = LocalWindow::default();
        let bytes = window.as_mut_slice();
        bytes[REGION_BYTES - 1] = 0x12;
        bytes[WINDOW_BYTES - 1] = 0x34;
        let mut restored = vec![0; WINDOW_BYTES];
        window.restore(&mut restored);
        assert_eq!(restored[REGION_BYTES - 1], 0x12);
        assert_eq!(restored[WINDOW_BYTES - 1], 0x34);
        let compact = LocalWindow::from_dense(restored.clone());
        assert_eq!(compact.bytes.len(), 2);
        assert_eq!(
            compact.spans()[0].as_slice(),
            &[[REGION_BYTES - 1, REGION_BYTES]]
        );
        assert_eq!(
            compact.spans()[1].as_slice(),
            &[[CODE_BYTES - 1, CODE_BYTES]]
        );
        let mut copied = vec![0; WINDOW_BYTES];
        compact.restore(&mut copied);
        assert_eq!(copied, restored);
    }

    #[test]
    fn fully_marked_regions_park_only_the_bytes_in_use() {
        let mut live = vec![0u8; WINDOW_BYTES];
        live[100..4000].fill(7);
        live[REGION_BYTES + 10..REGION_BYTES + 200_000].fill(9);
        let original = live.clone();
        let mut window = LocalWindow::default();
        let mut scratch = Vec::new();
        let full = [
            RegionSpans::full(REGION_BYTES),
            RegionSpans::full(CODE_BYTES),
        ];
        window.exchange_spanned(&mut live, &mut scratch, full);
        assert!(live.iter().all(|&byte| byte == 0));
        assert_eq!(window.spans()[0].as_slice(), &[[0, 4000]]);
        assert_eq!(window.spans()[1].as_slice(), &[[0, 200_000]]);
        assert_eq!(window.bytes.len(), 4000 + 200_000);
        window.exchange_spanned(&mut live, &mut scratch, [RegionSpans::default(); 2]);
        assert_eq!(live, original);
    }

    #[test]
    fn fully_marked_scattered_pages_round_trip() {
        let mut live = vec![0u8; WINDOW_BYTES];
        // Several runs per region with zero pages between them, unaligned
        // edges, and the last byte of each region.
        let writes = [
            (0, 3),
            (4095, 4097),
            (3 * 4096 + 17, 5 * 4096),
            (64 * 4096, 64 * 4096 + 1),
            (REGION_BYTES - 1, REGION_BYTES),
            (REGION_BYTES + 8192, REGION_BYTES + 8200),
            (REGION_BYTES + 1_000_000, REGION_BYTES + 1_300_001),
            (REGION_BYTES + 5_000_123, REGION_BYTES + 5_000_124),
            (WINDOW_BYTES - 2, WINDOW_BYTES),
        ];
        for (index, &(start, end)) in writes.iter().enumerate() {
            live[start..end].fill(index as u8 + 1);
        }
        let original = live.clone();
        let mut window = LocalWindow::default();
        let mut scratch = Vec::new();
        let full = [
            RegionSpans::full(REGION_BYTES),
            RegionSpans::full(CODE_BYTES),
        ];
        window.exchange_spanned(&mut live, &mut scratch, full);
        assert!(live.iter().all(|&byte| byte == 0));
        assert!(window.spans()[0].len > 1 && window.spans()[1].len > 1);
        assert!(window.bytes.len() < 400_000);
        let mut parked = vec![0xff; WINDOW_BYTES];
        window.restore(&mut parked);
        assert_eq!(parked, original);
        window.exchange_spanned(&mut live, &mut scratch, [RegionSpans::default(); 2]);
        assert_eq!(live, original);
    }

    #[test]
    fn large_partial_marks_are_narrowed_inside_the_marks_only() {
        let mut live = vec![0u8; WINDOW_BYTES];
        live[1_000_000..1_000_010].fill(1);
        live[1_300_000..1_300_010].fill(2);
        let original = live.clone();
        let mut marks = RegionSpans::default();
        marks.insert(900_000, 1_400_000, REGION_BYTES);
        assert_eq!(
            narrow_spans(&live[..REGION_BYTES], marks).as_slice(),
            &[[1_000_000, 1_000_010], [1_300_000, 1_300_010]]
        );
        let mut window = LocalWindow::default();
        let mut scratch = Vec::new();
        window.exchange_spanned(&mut live, &mut scratch, [marks, RegionSpans::default()]);
        assert_eq!(window.bytes.len(), 20);
        window.exchange_spanned(&mut live, &mut scratch, [RegionSpans::default(); 2]);
        assert_eq!(live, original);
    }

    #[test]
    fn narrowing_keeps_the_original_marks_if_fragmentation_grows_the_snapshot() {
        let mut live = vec![0u8; WINDOW_BYTES];
        let mut marks = RegionSpans::default();
        for start in [2 * 1024 * 1024, 3 * 1024 * 1024] {
            marks.insert(start, start + 160 * 1024, REGION_BYTES);
            for page in 0..9 {
                live[start + page * 8192] = 1;
            }
        }
        let original = live.clone();
        let mut window = LocalWindow::default();
        let mut scratch = Vec::new();
        window.exchange_spanned(&mut live, &mut scratch, [marks, RegionSpans::default()]);
        assert_eq!(window.spans()[0].as_slice(), marks.as_slice());
        assert_eq!(window.bytes.len(), 320 * 1024);
        assert!(!window.spans()[0].needs_scan);
        window.exchange_spanned(&mut live, &mut scratch, [RegionSpans::default(); 2]);
        assert_eq!(live, original);
    }

    #[test]
    fn scanned_marks_are_reused_until_the_layout_changes_or_a_broad_write_occurs() {
        let mut live = VmMemory::from_zeroed(vec![0; crate::HEAP_MEMORY_BASE]);
        let start = crate::LOCAL_MEMORY_BASE as usize + REGION_BYTES;
        let len = 768 * 1024;
        live[start..start + len].fill(1);
        let marks = live.local_spans()[1];
        assert!(marks.needs_scan);
        let scanned = narrow_spans(&live[start..], marks);
        assert_eq!(scanned.as_slice(), marks.as_slice());
        assert!(!scanned.needs_scan);
        live.set_local_spans([RegionSpans::default(), scanned]);

        live[start + 16] = 2;
        assert!(!live.local_spans()[1].needs_scan);

        live[start + len] = 3;
        assert!(live.local_spans()[1].needs_scan);
        let expanded = narrow_spans(&live[start..], live.local_spans()[1]);
        assert!(!expanded.needs_scan);
        live.set_local_spans([RegionSpans::default(), expanded]);

        live[start..start + len].fill(0);
        assert!(live.local_spans()[1].needs_scan);
        let remaining = narrow_spans(&live[start..], live.local_spans()[1]);
        assert_eq!(remaining.as_slice(), &[[len, len + 1]]);
        assert!(!remaining.needs_scan);
    }

    #[test]
    fn threads_get_their_own_bytes_back_after_many_switches() {
        let base = crate::LOCAL_MEMORY_BASE as usize;
        let mut live = VmMemory::from_zeroed(vec![0; crate::HEAP_MEMORY_BASE]);
        let mut parked: [LocalWindow; 3] = Default::default();
        // The last one belongs to the active thread, the others to `parked`.
        let mut expected = vec![vec![0u8; WINDOW_BYTES]; 4];
        let mut state = 0x9e37_79b9_7f4a_7c15u64;
        let mut roll = |limit: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 32) as usize % limit
        };
        for switch in 0..100 {
            for _ in 0..roll(4) {
                // Code changes seldom; zeros shrink the spans again.
                let region = if roll(6) == 0 { REGION_BYTES } else { 0 };
                let start = region + roll(6) * 70_000 + roll(40);
                let range = start..start + 1 + roll(9_000);
                let value = [0, 1 + roll(255) as u8][roll(3).min(1)];
                expected[3][range.clone()].fill(value);
                if roll(20) == 0 {
                    let all: &mut [u8] = &mut live;
                    all[base + range.start..base + range.end].fill(value);
                } else {
                    live[base + range.start..base + range.end].fill(value);
                }
            }
            let next = roll(parked.len());
            live.exchange_local(&mut parked[next]);
            expected.swap(3, next);
            assert!(live[base..base + WINDOW_BYTES] == expected[3][..], "switch {switch}");
        }
    }

    /// Hands the live window between two threads like
    /// `async_program::hand_over_memory`: the live marks go out with the
    /// outgoing thread and the incoming thread's parked spans become the live
    /// marks. Returns the time per switch pair.
    fn hand_over_pairs(
        live: &mut [u8],
        marks: &mut [RegionSpans; 2],
        parked: &mut LocalWindow,
        pairs: u32,
        mut on_resume: impl FnMut(&mut [u8], &mut [RegionSpans; 2]),
    ) -> std::time::Duration {
        let mut scratch = Vec::new();
        let started = std::time::Instant::now();
        for _ in 0..pairs {
            for _ in 0..2 {
                let incoming = parked.spans();
                parked.exchange_spanned(live, &mut scratch, *marks);
                *marks = incoming;
            }
            on_resume(live, marks);
        }
        started.elapsed() / pairs
    }

    // cargo test --release -p ethornell-vm bench_thread_hand_over -- --ignored --nocapture
    #[test]
    #[ignore]
    fn bench_thread_hand_over() {
        let full = [
            RegionSpans::full(REGION_BYTES),
            RegionSpans::full(CODE_BYTES),
        ];
        // Thread A (live): 4 KB data + 200 KB code in use, fully marked by
        // one whole-buffer borrow. Thread B (parked): 2 KB data.
        let mut a = vec![0u8; WINDOW_BYTES];
        a[100..4000].fill(7);
        a[REGION_BYTES + 10..REGION_BYTES + 200_000].fill(9);
        let mut b = vec![0u8; WINDOW_BYTES];
        b[50..2000].fill(3);
        let mut live = a.clone();
        let mut marks = full;
        let mut parked = LocalWindow::from_dense(b);
        let first = hand_over_pairs(&mut live, &mut marks, &mut parked, 1, |_, _| {});
        let steady = hand_over_pairs(&mut live, &mut marks, &mut parked, 200, |_, _| {});
        assert_eq!(live, a);
        eprintln!("one full mark: first pair {first:?}, later pairs {steady:?}");

        // Thread A marks 400 KiB (10 bytes nonzero) every time it runs, as a
        // large copy_within would; thread B has nothing in use.
        let mut partial = RegionSpans::default();
        partial.insert(1_000_000, 1_000_000 + 400 * 1024, REGION_BYTES);
        let mut live = vec![0u8; WINDOW_BYTES];
        live[1_000_000..1_000_010].fill(1);
        let mut marks = [partial, RegionSpans::default()];
        let mut parked = LocalWindow::default();
        let per_pair = hand_over_pairs(&mut live, &mut marks, &mut parked, 200, |_, marks| {
            marks[0].insert(1_000_000, 1_000_000 + 400 * 1024, REGION_BYTES);
        });
        assert_eq!(
            &live[1_000_000..1_000_011],
            &[1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0]
        );
        eprintln!("400 KiB mark on every run: {per_pair:?} per pair");
    }
}
