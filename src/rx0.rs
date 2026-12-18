use objc2::{
    rc::{Retained, autoreleasepool},
    runtime::ProtocolObject,
};
use objc2_foundation::NSString;
use objc2_metal::{
    MTLBuffer, MTLCommandBuffer, MTLCommandBufferStatus, MTLCommandEncoder, MTLCommandQueue,
    MTLComputeCommandEncoder, MTLComputePipelineState, MTLCreateSystemDefaultDevice, MTLDevice,
    MTLLibrary, MTLResourceOptions, MTLSize,
};
use serde::Deserialize;
use std::{
    error::Error,
    ffi::{c_uint, c_ulong, c_void},
    ptr::{self, NonNull},
    sync::Arc,
    time::{Duration, Instant},
};

const METAL_SOURCE: &str = concat!(
    include_str!("randomx_fp64.metal"),
    "\n",
    include_str!("randomx_aes.metal"),
    "\n",
    include_str!("randomx_blake2b.metal"),
    "\n",
    include_str!("randomx_vm.metal"),
);
const FIXTURES: &str = include_str!("../tests/fixtures/randomx-rx0.json");
const DATASET_CHUNK: usize = 1 << 30;
const DATASET_SIZE: usize = (2 << 30) + (32 << 20) - 64;
const SCRATCHPAD_SIZE: usize = 2 << 20;
const STATE_SIZE: usize = 41 * size_of::<u64>();
const PROGRAM_COUNT: usize = 8;
const DECODED_PROGRAM_SIZE: usize = 256 * 16;
const CONFIGURATION_SIZE: usize = 16 * size_of::<u64>();
const MAX_BATCH_SIZE: usize = 256;

type Buffer = Retained<ProtocolObject<dyn MTLBuffer>>;
type Pipeline = Retained<ProtocolObject<dyn MTLComputePipelineState>>;

unsafe extern "C" {
    fn getpagesize() -> std::ffi::c_int;
    fn randomx_alloc_cache(flags: c_uint) -> *mut c_void;
    fn randomx_init_cache(cache: *mut c_void, key: *const u8, key_size: usize);
    fn randomx_release_cache(cache: *mut c_void);
    fn randomx_alloc_dataset(flags: c_uint) -> *mut c_void;
    fn randomx_dataset_item_count() -> c_ulong;
    fn randomx_init_dataset(
        dataset: *mut c_void,
        cache: *mut c_void,
        start: c_ulong,
        count: c_ulong,
    );
    fn randomx_get_dataset_memory(dataset: *mut c_void) -> *const u8;
    fn randomx_release_dataset(dataset: *mut c_void);
    fn randomx_create_vm(flags: c_uint, cache: *mut c_void, dataset: *mut c_void) -> *mut c_void;
    fn randomx_calculate_hash(vm: *mut c_void, input: *const u8, size: usize, output: *mut u8);
    fn randomx_destroy_vm(vm: *mut c_void);
}

struct Cache(NonNull<c_void>);
struct Dataset(NonNull<c_void>);
struct ReferenceVm<'a> {
    vm: NonNull<c_void>,
    _dataset: &'a Dataset,
}

impl Drop for ReferenceVm<'_> {
    fn drop(&mut self) {
        unsafe { randomx_destroy_vm(self.vm.as_ptr()) };
    }
}

impl ReferenceVm<'_> {
    fn hash(&mut self, input: &[u8]) -> [u8; 32] {
        let mut output = [0; 32];
        unsafe {
            randomx_calculate_hash(
                self.vm.as_ptr(),
                input.as_ptr(),
                input.len(),
                output.as_mut_ptr(),
            )
        };
        output
    }
}

// Cache initialization finishes before sharing. Dataset workers read the cache and
// initialize disjoint ranges, an operation supported by the RandomX C API.
unsafe impl Sync for Cache {}
unsafe impl Sync for Dataset {}
// After initialization the dataset is immutable. RandomX releases ordinary
// heap memory and does not require destruction on the allocating thread.
unsafe impl Send for Dataset {}

impl Drop for Cache {
    fn drop(&mut self) {
        unsafe { randomx_release_cache(self.0.as_ptr()) };
    }
}

impl Drop for Dataset {
    fn drop(&mut self) {
        unsafe { randomx_release_dataset(self.0.as_ptr()) };
    }
}

impl Dataset {
    fn build(key: &[u8]) -> Result<Arc<Self>, Box<dyn Error>> {
        const RANDOMX_FLAG_JIT: c_uint = 8;
        let cache = Cache(
            NonNull::new(unsafe { randomx_alloc_cache(RANDOMX_FLAG_JIT) })
                .ok_or("RandomX could not allocate a JIT cache")?,
        );
        unsafe { randomx_init_cache(cache.0.as_ptr(), key.as_ptr(), key.len()) };
        let dataset = Self(
            NonNull::new(unsafe { randomx_alloc_dataset(0) })
                .ok_or("RandomX could not allocate its dataset")?,
        );
        let count = unsafe { randomx_dataset_item_count() };
        if count != (DATASET_SIZE / 64) as c_ulong {
            return Err("RandomX library returned an unexpected dataset size".into());
        }
        let workers = std::thread::available_parallelism()?.get().min(8) as c_ulong;
        std::thread::scope(|scope| {
            for worker in 0..workers {
                let start = count * worker / workers;
                let end = count * (worker + 1) / workers;
                let cache = &cache;
                let dataset = &dataset;
                scope.spawn(move || dataset.initialize_range(cache, start, end - start));
            }
        });
        Ok(Arc::new(dataset))
    }

    fn initialize_range(&self, cache: &Cache, start: c_ulong, count: c_ulong) {
        unsafe { randomx_init_dataset(self.0.as_ptr(), cache.0.as_ptr(), start, count) };
    }

    fn reference_vm(&self) -> Result<ReferenceVm<'_>, Box<dyn Error>> {
        const FULL_MEMORY: c_uint = 4;
        const SECURE_JIT: c_uint = 8 | 16;
        let vm = [FULL_MEMORY | SECURE_JIT, FULL_MEMORY]
            .into_iter()
            .find_map(|flags| {
                NonNull::new(unsafe { randomx_create_vm(flags, ptr::null_mut(), self.0.as_ptr()) })
            })
            .ok_or("RandomX could not create a full-memory reference VM")?;
        Ok(ReferenceVm { vm, _dataset: self })
    }

    fn upload(
        self: &Arc<Self>,
        device: &ProtocolObject<dyn MTLDevice>,
    ) -> Result<[Buffer; 3], Box<dyn Error>> {
        let memory = unsafe { randomx_get_dataset_memory(self.0.as_ptr()) };
        let copy = |offset, length| {
            let buffer = allocate(device, length)?;
            // RandomX completed initialization, and the GPU has not used the buffer yet.
            unsafe {
                ptr::copy_nonoverlapping(
                    memory.add(offset),
                    buffer.contents().as_ptr().cast(),
                    length,
                )
            };
            Ok::<_, Box<dyn Error>>(buffer)
        };
        // Metal requires page-aligned pointers and lengths. RandomX only
        // promises cache-line alignment. Never round the short tail up beyond
        // its allocation, and fall back to copying on incompatible devices.
        let page = unsafe { getpagesize() } as usize;
        let mut shared = 0;
        let mut chunk = |offset: usize, length: usize| {
            let ptr = unsafe { memory.add(offset) };
            if device.hasUnifiedMemory()
                && ptr.addr().is_multiple_of(page)
                && length.is_multiple_of(page)
            {
                // Metal copies this block and releases its Arc when the last
                // buffer reference (including outstanding commands) is gone.
                let owner = Arc::clone(self);
                let release = block2::RcBlock::new(move |_: NonNull<c_void>, _: usize| {
                    let _ = &owner;
                });
                // Only the immutable dataset arguments in rx0_program use
                // these buffers. The CPU reference is also read-only.
                if let Some(buffer) = unsafe {
                    device.newBufferWithBytesNoCopy_length_options_deallocator(
                        NonNull::new(ptr.cast_mut().cast()).unwrap(),
                        length,
                        MTLResourceOptions::StorageModeShared,
                        Some(&release),
                    )
                } {
                    shared += length;
                    return Ok::<_, Box<dyn Error>>(buffer);
                }
            }
            copy(offset, length)
        };
        let buffers = [
            chunk(0, DATASET_CHUNK)?,
            chunk(DATASET_CHUNK, DATASET_CHUNK)?,
            chunk(2 * DATASET_CHUNK, DATASET_SIZE - 2 * DATASET_CHUNK)?,
        ];
        println!(
            "RandomX dataset shared without copying: {} MiB",
            shared >> 20
        );
        Ok(buffers)
    }
}

fn allocate(device: &ProtocolObject<dyn MTLDevice>, size: usize) -> Result<Buffer, Box<dyn Error>> {
    device
        .newBufferWithLength_options(size, MTLResourceOptions::StorageModeShared)
        .ok_or_else(|| format!("Metal could not allocate a {size}-byte shared buffer").into())
}

fn dispatch(
    command: &ProtocolObject<dyn MTLCommandBuffer>,
    pipeline: &ProtocolObject<dyn MTLComputePipelineState>,
    buffers: &[&Buffer],
    count: usize,
    group: usize,
) -> Result<(), Box<dyn Error>> {
    let encoder = command
        .computeCommandEncoder()
        .ok_or("Could not create Metal encoder")?;
    encoder.setComputePipelineState(pipeline);
    for (index, buffer) in buffers.iter().enumerate() {
        // Buffers cover the kernel's addressable range for every dispatched slot.
        unsafe { encoder.setBuffer_offset_atIndex(Some(buffer), 0, index) };
    }
    encoder.dispatchThreads_threadsPerThreadgroup(
        MTLSize {
            width: count,
            height: 1,
            depth: 1,
        },
        MTLSize {
            width: group.min(count),
            height: 1,
            depth: 1,
        },
    );
    encoder.endEncoding();
    Ok(())
}

struct MetalHasher {
    device: Retained<ProtocolObject<dyn MTLDevice>>,
    queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    initialize: Pipeline,
    prepare: Pipeline,
    program: Pipeline,
    finalize: Pipeline,
}

impl MetalHasher {
    fn load() -> Result<Self, Box<dyn Error>> {
        let device = MTLCreateSystemDefaultDevice().ok_or("No Metal device is visible")?;
        if device.maxBufferLength() < DATASET_CHUNK {
            return Err("The Metal device cannot allocate a 1 GiB dataset chunk".into());
        }
        let queue = device
            .newCommandQueue()
            .ok_or("Could not create Metal queue")?;
        let library =
            device.newLibraryWithSource_options_error(&NSString::from_str(METAL_SOURCE), None)?;
        let pipeline = |name| {
            let function = library
                .newFunctionWithName(&NSString::from_str(name))
                .ok_or("Missing Metal kernel")?;
            Ok::<_, Box<dyn Error>>(device.newComputePipelineStateWithFunction_error(&function)?)
        };
        let initialize = pipeline("rx0_initialize")?;
        let prepare = pipeline("rx0_prepare")?;
        let program = pipeline("rx0_program")?;
        let finalize = pipeline("rx0_finalize")?;
        Ok(Self {
            device,
            queue,
            initialize,
            prepare,
            program,
            finalize,
        })
    }

    fn batch(
        &self,
        count: usize,
        input_capacity: usize,
        group: usize,
    ) -> Result<MetalBatch, Box<dyn Error>> {
        if count == 0
            || count > MAX_BATCH_SIZE
            || group == 0
            || group > count
            || group > self.program.maxTotalThreadsPerThreadgroup()
        {
            return Err("Invalid Metal batch or threadgroup size".into());
        }
        let gpu_buffer = |size| {
            self.device
                .newBufferWithLength_options(size, MTLResourceOptions::StorageModePrivate)
                .ok_or_else(|| format!("Metal could not allocate a {size}-byte GPU buffer"))
        };
        Ok(MetalBatch {
            input: allocate(&self.device, input_capacity.max(1))?,
            descriptors: allocate(&self.device, count * 8)?,
            scratchpad: gpu_buffer(SCRATCHPAD_SIZE * count)?,
            state: gpu_buffer(STATE_SIZE * count)?,
            code: gpu_buffer(DECODED_PROGRAM_SIZE * count)?,
            configuration: gpu_buffer(CONFIGURATION_SIZE * count)?,
            result: allocate(&self.device, 32 * count)?,
            count,
            input_capacity,
            group,
            profile: false,
        })
    }

    fn hash_batch(
        &self,
        batch: &MetalBatch,
        inputs: &[Vec<u8>],
        dataset: &[Buffer; 3],
    ) -> Result<BatchResult, Box<dyn Error>> {
        let count = inputs.len();
        if count == 0
            || count > batch.count
            || inputs.iter().map(Vec::len).sum::<usize>() > batch.input_capacity
        {
            return Err("Inputs do not fit the Metal batch buffers".into());
        }
        let mut offset = 0;
        for (slot, input) in inputs.iter().enumerate() {
            let descriptor = [u32::try_from(offset)?, u32::try_from(input.len())?];
            // All previous GPU work using these buffers finished before reuse.
            unsafe {
                ptr::copy_nonoverlapping(
                    input.as_ptr(),
                    batch.input.contents().as_ptr().cast::<u8>().add(offset),
                    input.len(),
                );
                ptr::copy_nonoverlapping(
                    descriptor.as_ptr(),
                    batch
                        .descriptors
                        .contents()
                        .as_ptr()
                        .cast::<u32>()
                        .add(2 * slot),
                    2,
                );
            }
            offset += input.len();
        }

        let initialize = |command: &ProtocolObject<dyn MTLCommandBuffer>| {
            dispatch(
                command,
                &self.initialize,
                &[
                    &batch.input,
                    &batch.descriptors,
                    &batch.scratchpad,
                    &batch.state,
                ],
                count,
                batch.group,
            )
        };
        let programs = |command: &ProtocolObject<dyn MTLCommandBuffer>| {
            for _ in 0..PROGRAM_COUNT {
                dispatch(
                    command,
                    &self.prepare,
                    &[&batch.state, &batch.code, &batch.configuration],
                    count,
                    batch.group,
                )?;
                dispatch(
                    command,
                    &self.program,
                    &[
                        &dataset[0],
                        &dataset[1],
                        &dataset[2],
                        &batch.scratchpad,
                        &batch.state,
                        &batch.code,
                        &batch.configuration,
                    ],
                    count,
                    batch.group,
                )?;
            }
            Ok::<_, Box<dyn Error>>(())
        };
        let finalize = |command: &ProtocolObject<dyn MTLCommandBuffer>| {
            dispatch(
                command,
                &self.finalize,
                &[&batch.scratchpad, &batch.state, &batch.result],
                count,
                batch.group,
            )
        };
        let new_command = || {
            self.queue
                .commandBuffer()
                .ok_or("Could not create Metal command buffer")
        };
        let run = |command: &ProtocolObject<dyn MTLCommandBuffer>| -> Result<f64, Box<dyn Error>> {
            command.commit();
            command.waitUntilCompleted();
            if command.status() != MTLCommandBufferStatus::Completed {
                return Err(format!("Metal command failed: {:?}", command.error()).into());
            }
            let elapsed = command.GPUEndTime() - command.GPUStartTime();
            if !elapsed.is_finite() || elapsed <= 0.0 {
                return Err("Metal did not report a usable GPU duration".into());
            }
            Ok(elapsed)
        };
        let (seconds, stage_times) = if batch.profile {
            let command = new_command()?;
            initialize(&command)?;
            let init = run(&command)?;
            let command = new_command()?;
            programs(&command)?;
            let vm = run(&command)?;
            let command = new_command()?;
            finalize(&command)?;
            let finish = run(&command)?;
            (init + vm + finish, Some([init, vm, finish]))
        } else {
            let command = new_command()?;
            initialize(&command)?;
            programs(&command)?;
            finalize(&command)?;
            (run(&command)?, None)
        };

        // The GPU wrote exactly one 32-byte result for each input.
        let hashes = unsafe {
            std::slice::from_raw_parts(batch.result.contents().as_ptr().cast::<[u8; 32]>(), count)
                .to_vec()
        };
        Ok(BatchResult {
            hashes,
            gpu_seconds: seconds,
            stage_times,
        })
    }
}

struct BatchResult {
    hashes: Vec<[u8; 32]>,
    gpu_seconds: f64,
    stage_times: Option<[f64; 3]>,
}

struct MetalBatch {
    input: Buffer,
    descriptors: Buffer,
    scratchpad: Buffer,
    state: Buffer,
    code: Buffer,
    configuration: Buffer,
    result: Buffer,
    count: usize,
    input_capacity: usize,
    group: usize,
    profile: bool,
}

#[derive(Deserialize)]
struct Fixtures {
    algorithm: String,
    upstream_vectors: Vec<UpstreamVector>,
    unmineable_job: PoolJob,
}

#[derive(Deserialize)]
struct UpstreamVector {
    id: String,
    key_hex: String,
    input_hex: String,
    expected_hash_hex: String,
}

#[derive(Deserialize)]
struct PoolJob {
    algo: String,
    seed_hash: String,
    blob: String,
    nonce_offset_bytes: usize,
    vectors: Vec<PoolVector>,
}

#[derive(Deserialize)]
struct PoolVector {
    nonce_hex: String,
    input_hex: String,
    expected_hash_hex: String,
}

pub(crate) fn decode_hex(hex: &str) -> Result<Vec<u8>, Box<dyn Error>> {
    if !hex.is_ascii() || !hex.len().is_multiple_of(2) {
        return Err("Invalid hexadecimal fixture".into());
    }
    (0..hex.len())
        .step_by(2)
        .map(|i| Ok(u8::from_str_radix(&hex[i..i + 2], 16)?))
        .collect()
}

pub(crate) fn encode_hex(bytes: &[u8]) -> String {
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write;
        write!(output, "{byte:02x}").expect("writing into a String succeeds");
    }
    output
}

fn fixtures() -> Result<Fixtures, Box<dyn Error>> {
    let fixtures: Fixtures = serde_json::from_str(FIXTURES)?;
    if fixtures.algorithm != "rx/0" || fixtures.unmineable_job.algo != "rx/0" {
        return Err("Expected RandomX rx/0 fixtures".into());
    }
    Ok(fixtures)
}

type TestVector = (String, Vec<u8>, Vec<u8>);

fn check_vectors(
    hasher: &MetalHasher,
    dataset: &[Buffer; 3],
    vectors: &[TestVector],
    group: usize,
) -> Result<(), Box<dyn Error>> {
    let inputs: Vec<_> = vectors.iter().map(|(_, input, _)| input.clone()).collect();
    let batch = hasher.batch(
        inputs.len(),
        inputs.iter().map(Vec::len).sum(),
        group.min(inputs.len()),
    )?;
    let result = autoreleasepool(|_| hasher.hash_batch(&batch, &inputs, dataset))?;
    for ((id, _, expected), actual) in vectors.iter().zip(result.hashes) {
        if actual.as_slice() != expected {
            return Err(format!(
                "{id}: expected {}, GPU returned {}",
                encode_hex(expected),
                encode_hex(&actual)
            )
            .into());
        }
        println!("{id}: {}", encode_hex(&actual));
    }
    println!(
        "{} concurrent vectors verified in {:.3} s of GPU time",
        vectors.len(),
        result.gpu_seconds
    );
    Ok(())
}

impl PoolJob {
    fn test_vectors(&self) -> Result<Vec<TestVector>, Box<dyn Error>> {
        self.vectors
            .iter()
            .map(|v| {
                Ok((
                    format!("unMineable nonce {}", v.nonce_hex),
                    decode_hex(&v.input_hex)?,
                    decode_hex(&v.expected_hash_hex)?,
                ))
            })
            .collect()
    }
}

pub(crate) fn verify() -> Result<(), Box<dyn Error>> {
    let fixtures = fixtures()?;
    let hasher = MetalHasher::load()?;
    println!("GPU: {}", hasher.device.name());

    let mut groups = std::collections::BTreeMap::<String, Vec<TestVector>>::new();
    for v in fixtures.upstream_vectors {
        groups.entry(v.key_hex).or_default().push((
            v.id,
            decode_hex(&v.input_hex)?,
            decode_hex(&v.expected_hash_hex)?,
        ));
    }
    let pool = fixtures.unmineable_job;
    groups
        .entry(pool.seed_hash.clone())
        .or_default()
        .extend(pool.test_vectors()?);
    let mut verified = 0;
    for (key, vectors) in groups {
        println!("Preparing RandomX dataset for {}", vectors[0].0);
        let dataset = Dataset::build(&decode_hex(&key)?)?.upload(&hasher.device)?;
        check_vectors(&hasher, &dataset, &vectors, 1)?;
        verified += vectors.len();
    }
    println!("All {verified} RandomX rx/0 hashes matched byte for byte.");
    Ok(())
}

struct CompletedBatch {
    first_nonce: u32,
    hashes: Vec<[u8; 32]>,
}

pub(crate) fn benchmark(
    count: usize,
    minimum: Duration,
    group: usize,
) -> Result<(), Box<dyn Error>> {
    if minimum.is_zero() {
        return Err("Benchmark duration must be positive".into());
    }
    let pool = fixtures()?.unmineable_job;
    let hasher = MetalHasher::load()?;
    let template = decode_hex(&pool.blob)?;
    let nonce_offset = pool.nonce_offset_bytes;
    if nonce_offset > template.len().saturating_sub(4) || template.len() < 4 {
        return Err("Invalid benchmark nonce offset".into());
    }
    let input_capacity = template
        .len()
        .checked_mul(count)
        .ok_or("Input buffer size overflow")?;
    let batch = hasher.batch(count, input_capacity, group)?;
    println!(
        "GPU: {} | {count} hashes per batch | {group} threads per group",
        hasher.device.name()
    );
    println!("Preparing the dataset for the captured unMineable job");
    let cpu_dataset = Dataset::build(&decode_hex(&pool.seed_hash)?)?;
    let gpu_dataset = cpu_dataset.upload(&hasher.device)?;

    let mut reference = cpu_dataset.reference_vm()?;
    let pool_vectors = pool.test_vectors()?;
    for (id, input, expected) in &pool_vectors {
        if reference.hash(input).as_slice() != expected {
            return Err(format!("CPU reference disagreed with {id}").into());
        }
    }
    check_vectors(&hasher, &gpu_dataset, &pool_vectors, group)?;
    println!("Warming up with a full batch");
    let mut inputs = vec![template; count];
    for (slot, input) in inputs.iter_mut().enumerate() {
        input[nonce_offset..nonce_offset + 4].copy_from_slice(&(slot as u32).to_le_bytes());
    }
    autoreleasepool(|_| hasher.hash_batch(&batch, &inputs, &gpu_dataset))?;

    println!(
        "Measuring completed batches for at least {:.0} s",
        minimum.as_secs_f64()
    );
    let mut completed = Vec::new();
    let mut nonce = count as u32;
    let mut gpu_seconds = 0.0;
    let start = Instant::now();
    while start.elapsed() < minimum || completed.len() < 3 {
        let first_nonce = nonce;
        for input in &mut inputs {
            input[nonce_offset..nonce_offset + 4].copy_from_slice(&nonce.to_le_bytes());
            nonce = nonce
                .checked_add(1)
                .ok_or("Benchmark nonce range exhausted")?;
        }
        let batch_start = Instant::now();
        let result = autoreleasepool(|_| hasher.hash_batch(&batch, &inputs, &gpu_dataset))?;
        gpu_seconds += result.gpu_seconds;
        completed.push(CompletedBatch {
            first_nonce,
            hashes: result.hashes,
        });
        println!(
            "Batch {}: {:.3} s wall, {:.3} s GPU, {:.4} H/s wall",
            completed.len(),
            batch_start.elapsed().as_secs_f64(),
            result.gpu_seconds,
            count as f64 / batch_start.elapsed().as_secs_f64(),
        );
    }
    let wall_seconds = start.elapsed().as_secs_f64();
    let hashes = completed.len() * count;
    println!("Checking all {hashes} timed hashes against the upstream CPU reference");
    let input = &mut inputs[0];
    for batch in completed {
        for (index, actual) in batch.hashes.into_iter().enumerate() {
            let nonce = batch.first_nonce + index as u32;
            input[nonce_offset..nonce_offset + 4].copy_from_slice(&nonce.to_le_bytes());
            let expected = reference.hash(input);
            if actual != expected {
                return Err(format!(
                    "Benchmark nonce {nonce}: expected {}, GPU returned {}",
                    encode_hex(&expected),
                    encode_hex(&actual)
                )
                .into());
            }
        }
    }
    println!("Verified {hashes}/{hashes} timed RandomX rx/0 hashes, byte for byte.");
    println!(
        "Sustained: {hashes} hashes / {:.3} s wall = {:.4} H/s ({:.4} H/s GPU timestamps)",
        wall_seconds,
        hashes as f64 / wall_seconds,
        hashes as f64 / gpu_seconds,
    );
    Ok(())
}

pub(crate) fn profile(count: usize, groups: &[usize]) -> Result<(), Box<dyn Error>> {
    let pool = fixtures()?.unmineable_job;
    let hasher = MetalHasher::load()?;
    let template = decode_hex(&pool.blob)?;
    let offset = pool.nonce_offset_bytes;
    if count == 0 || count > MAX_BATCH_SIZE || groups.is_empty() {
        return Err("Invalid profiling batch or threadgroup sizes".into());
    }
    let mut inputs = vec![template; count];
    for (slot, input) in inputs.iter_mut().enumerate() {
        input[offset..offset + 4].copy_from_slice(&(slot as u32).to_le_bytes());
    }
    let size = inputs.iter().map(Vec::len).sum();
    println!(
        "GPU: {} | SIMD width: {} | {count} hashes per profile",
        hasher.device.name(),
        hasher.program.threadExecutionWidth()
    );
    let cpu = Dataset::build(&decode_hex(&pool.seed_hash)?)?;
    let dataset = cpu.upload(&hasher.device)?;
    let mut reference = cpu.reference_vm()?;
    let expected: Vec<_> = inputs.iter().map(|input| reference.hash(input)).collect();
    for &group in groups {
        let mut batch = hasher.batch(count, size, group)?;
        batch.profile = true;
        println!("Profiling {group} threads per group");
        let result = autoreleasepool(|_| hasher.hash_batch(&batch, &inputs, &dataset))?;
        if result.hashes != expected {
            return Err(format!("Profile hashes differ at group size {group}").into());
        }
        let [init, vm, finish] = result.stage_times.ok_or("No phase times recorded")?;
        println!(
            "{group}/group: init {init:.4} s | VM {vm:.4} s | finish {finish:.4} s | {:.4} H/s | {count}/{count} correct",
            count as f64 / result.gpu_seconds
        );
    }
    Ok(())
}

pub(crate) fn pool_check(address: &str) -> Result<(), Box<dyn Error>> {
    let login = crate::stratum::sol_login(address)?;
    let client = crate::stratum::Client::connect(crate::stratum::UNMINEABLE, &login)?;
    println!(
        "unMineable assigned rx/0 | height {} | share difficulty {}",
        client
            .job
            .height
            .map_or_else(|| "unknown".into(), |height| height.to_string()),
        client.job.difficulty(),
    );
    Ok(())
}

#[derive(Default)]
struct MiningStats {
    hashes: u64,
    accepted: u64,
    rejected: u64,
}

impl MiningStats {
    fn show(&self) {
        println!(
            "{} GPU hashes | {} accepted | {} rejected",
            self.hashes, self.accepted, self.rejected
        );
    }
}

fn mining_inputs(slots: &mut [Vec<u8>], nonces: std::ops::Range<u64>) -> &[Vec<u8>] {
    use crate::stratum::NONCE_OFFSET;
    let active = &mut slots[..(nonces.end - nonces.start) as usize];
    for (input, nonce) in active.iter_mut().zip(nonces) {
        input[NONCE_OFFSET..NONCE_OFFSET + 4].copy_from_slice(&(nonce as u32).to_le_bytes());
    }
    active
}

#[test]
fn reused_slots_match_captured_inputs() -> Result<(), Box<dyn Error>> {
    let job = fixtures()?.unmineable_job;
    let mut slots = vec![decode_hex(&job.blob)?; 2];
    let inputs = mining_inputs(&mut slots, 0..2);
    assert_eq!(inputs[0], decode_hex(&job.vectors[0].input_hex)?);
    assert_eq!(inputs[1], decode_hex(&job.vectors[1].input_hex)?);
    for vector in &job.vectors[2..] {
        let nonce = u32::from_le_bytes(decode_hex(&vector.nonce_hex)?.try_into().unwrap()) as u64;
        let inputs = mining_inputs(&mut slots, nonce..nonce + 1);
        assert_eq!(inputs, &[decode_hex(&vector.input_hex)?]);
    }
    Ok(())
}

fn mine_session(
    hasher: &MetalHasher,
    login: &str,
    endpoint: &str,
    until: Instant,
    stop_after_first: bool,
    reduced_duty: bool,
    stats: &mut MiningStats,
) -> Result<(), Box<dyn Error>> {
    use crate::stratum::{Client, Job};
    const COUNT: usize = 32;
    let mut client = Client::connect(endpoint, login)?;
    let batch = hasher.batch(COUNT, COUNT * 408, 1)?;
    let mut gpu_dataset = None;
    let mut cpu_dataset = None;
    let mut seed = None;
    let mut current: Option<Job> = None;
    let mut slots = vec![Vec::new(); COUNT];
    let mut next_nonce = 0;
    let mut end_nonce = 0;
    let mut last_report = Instant::now();

    while Instant::now() < until {
        client.refresh()?;
        client.keepalive()?;
        if current.as_ref() != Some(&client.job) {
            let job = client.job.clone();
            (next_nonce, end_nonce) = job.nonce_range();
            for slot in &mut slots {
                slot.clone_from(&job.blob);
            }
            println!(
                "rx/0 job at height {:?} | difficulty {}",
                job.height,
                job.difficulty()
            );
            if seed != Some(job.seed) {
                drop(gpu_dataset.take());
                drop(cpu_dataset.take());
                let dataset = Dataset::build(&job.seed)?;
                gpu_dataset = Some(dataset.upload(&hasher.device)?);
                cpu_dataset = Some(dataset);
                seed = Some(job.seed);
            }
            current = Some(job);
            // A job can arrive while the CPU builds its dataset.
            continue;
        }
        let job = current.as_ref().expect("active mining job");
        if next_nonce == end_nonce {
            std::thread::sleep(Duration::from_millis(150));
            continue;
        }

        let batch_end = (next_nonce + COUNT as u64).min(end_nonce);
        // The job template stays fixed between batches, including the last
        // partial batch. Only the nonce changes for each active slot.
        let inputs = mining_inputs(&mut slots, next_nonce..batch_end);
        let result = autoreleasepool(|_| {
            hasher.hash_batch(
                &batch,
                inputs,
                gpu_dataset.as_ref().expect("loaded dataset"),
            )
        })?;
        stats.hashes += inputs.len() as u64;
        let first_nonce = next_nonce;
        next_nonce = batch_end;
        let mut reference = None;
        for (index, (input, hash)) in inputs.iter().zip(result.hashes).enumerate() {
            if !job.accepts(&hash) {
                continue;
            }
            client.refresh()?;
            if client.job != *job {
                break;
            }
            if reference.is_none() {
                reference = Some(
                    cpu_dataset
                        .as_ref()
                        .expect("loaded dataset")
                        .reference_vm()?,
                );
            }
            let expected = reference.as_mut().expect("reference VM").hash(input);
            if expected != hash {
                return Err("Metal and CPU disagreed on a candidate share".into());
            }
            let nonce = (first_nonce + index as u64) as u32;
            match client.submit(job, nonce, &hash)? {
                Ok(()) => {
                    stats.accepted += 1;
                    println!("Pool accepted share {}", stats.accepted);
                    if stop_after_first {
                        return Ok(());
                    }
                }
                Err(reason) => {
                    stats.rejected += 1;
                    eprintln!("Pool rejected share: {reason}");
                }
            }
            if Instant::now() >= until {
                break;
            }
        }
        if last_report.elapsed() >= Duration::from_secs(30) {
            stats.show();
            last_report = Instant::now();
        }
        if reduced_duty {
            let idle = Duration::from_secs_f64(result.gpu_seconds);
            std::thread::sleep(idle.min(until.saturating_duration_since(Instant::now())));
        }
    }
    Ok(())
}

pub(crate) fn mine_sol(
    address: &str,
    duration: Duration,
    endpoint: &str,
    stop_after_first: bool,
) -> Result<(), Box<dyn Error>> {
    let login = crate::stratum::sol_login(address)?;
    if duration.is_zero() {
        return Err("Mining duration must be positive".into());
    }
    let until = Instant::now()
        .checked_add(duration)
        .ok_or("Mining duration is too large")?;
    let reduced_duty = match std::env::var("RANDOMX_METAL_DUTY_CYCLE").ok().as_deref() {
        Some("50") => true,
        None | Some("100") => false,
        _ => return Err("RANDOMX_METAL_DUTY_CYCLE must be 50 or 100".into()),
    };
    let hasher = MetalHasher::load()?;
    println!("GPU: {} | SOL payout over {endpoint}", hasher.device.name());
    let mut stats = MiningStats::default();
    loop {
        match autoreleasepool(|_| {
            mine_session(
                &hasher,
                &login,
                endpoint,
                until,
                stop_after_first,
                reduced_duty,
                &mut stats,
            )
        }) {
            Ok(()) => break,
            Err(error) if error.downcast_ref::<std::io::Error>().is_some() => {
                eprintln!("Stratum connection interrupted: {error}");
                let remaining = until.saturating_duration_since(Instant::now());
                if remaining <= Duration::from_secs(5) {
                    stats.show();
                    return Err(error);
                }
                std::thread::sleep(Duration::from_secs(5));
            }
            Err(error) => return Err(error),
        }
    }
    stats.show();
    if stop_after_first && stats.accepted == 0 {
        return Err("Mining window ended before unMineable accepted a share".into());
    }
    Ok(())
}
