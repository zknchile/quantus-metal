use objc2::rc::autoreleasepool;
use objc2::runtime::ProtocolObject;
use objc2_foundation::NSString;
use objc2_metal::{
    MTLBuffer, MTLCommandBuffer, MTLCommandBufferStatus, MTLCommandEncoder, MTLCommandQueue,
    MTLComputeCommandEncoder, MTLComputePipelineState, MTLCreateSystemDefaultDevice, MTLDevice,
    MTLLibrary, MTLResourceOptions, MTLSize,
};
use std::{arch::asm, error::Error, mem::size_of_val, ptr, slice};

#[cfg(feature = "rx0")]
mod rx0;
#[cfg(feature = "rx0")]
mod stratum;

const METAL_SOURCE: &str = include_str!("randomx_fp64.metal");
const SEQUENCE_STEPS: u32 = 4;
const SEQUENCE_CASES: usize = 32_768;
// Combine the register and memory variants of FADD and FSUB in RandomX v1.
const OPERATIONS_PER_STEP: [u32; 5] = [21, 21, 32, 4, 6];
const OPERATIONS_PER_SEQUENCE: u32 = SEQUENCE_STEPS * 84;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct Case {
    a: u64,
    b: u64,
    operation: u32,
    mode: u32,
}

fn native(case: Case) -> u64 {
    // FPCR values swap the directions used by RandomX's enum.
    let rounding = [0_u64, 2, 1, 3][case.mode as usize] << 22;
    let a = f64::from_bits(case.a);
    let b = f64::from_bits(case.b);
    let result: f64;
    macro_rules! instruction {
        ($op:literal $(, $rhs:literal)?) => {
            // Only the selected IEEE instruction executes with the temporary FPCR.
            // Restore both control and status registers before returning to Rust.
            unsafe {
                asm!(
                    "mrs {old_control}, fpcr",
                    "mrs {old_status}, fpsr",
                    "bic {control}, {old_control}, #0x1c00000",
                    "orr {control}, {control}, {rounding}",
                    "msr fpcr, {control}",
                    concat!($op, " {result:d}, {a:d}" $(, $rhs)?),
                    "msr fpsr, {old_status}",
                    "msr fpcr, {old_control}",
                    old_control = out(reg) _,
                    old_status = out(reg) _,
                    control = out(reg) _,
                    rounding = in(reg) rounding,
                    a = in(vreg) a,
                    b = in(vreg) b,
                    // Keep b as an operand for the square-root form too.
                    result = lateout(vreg) result,
                    options(nostack),
                )
            }
        };
    }
    match case.operation {
        0 => instruction!("fadd", ", {b:d}"),
        1 => instruction!("fsub", ", {b:d}"),
        2 => instruction!("fmul", ", {b:d}"),
        3 => instruction!("fdiv", ", {b:d}"),
        4 => instruction!("fsqrt", " // {b:d}"),
        _ => unreachable!("operation out of range"),
    }
    result.to_bits()
}

fn native_sequence(mut case: Case) -> u64 {
    let mode = case.mode;
    for step in 0..SEQUENCE_STEPS {
        case.mode = (mode + step) & 3;
        for _ in 0..OPERATIONS_PER_STEP[0] {
            case.operation = 0;
            case.a = native(case);
            case.operation = 1;
            case.a = native(case);
        }
        for (operation, &count) in OPERATIONS_PER_STEP.iter().enumerate().skip(2) {
            case.operation = operation as u32;
            for _ in 0..count {
                case.a = native(case);
            }
        }
    }
    case.a
}

fn run_gpu(
    device: &ProtocolObject<dyn MTLDevice>,
    queue: &ProtocolObject<dyn MTLCommandQueue>,
    pipeline: &ProtocolObject<dyn MTLComputePipelineState>,
    cases: &[Case],
) -> Result<(Vec<u64>, f64), Box<dyn Error>> {
    let input = device
        .newBufferWithLength_options(size_of_val(cases), MTLResourceOptions::StorageModeShared)
        .ok_or("Metal could not allocate the input buffer")?;
    let output = device
        .newBufferWithLength_options(
            std::mem::size_of::<u64>() * cases.len(),
            MTLResourceOptions::StorageModeShared,
        )
        .ok_or("Metal could not allocate the output buffer")?;

    // Metal owns both allocations. The shared buffers have no outstanding GPU work.
    unsafe {
        ptr::copy_nonoverlapping(
            cases.as_ptr(),
            input.contents().as_ptr().cast(),
            cases.len(),
        );
    }
    let buffer = queue
        .commandBuffer()
        .ok_or("Metal did not create a command buffer")?;
    let encoder = buffer
        .computeCommandEncoder()
        .ok_or("Metal did not create an encoder")?;
    encoder.setComputePipelineState(pipeline);
    unsafe {
        encoder.setBuffer_offset_atIndex(Some(&input), 0, 0);
        encoder.setBuffer_offset_atIndex(Some(&output), 0, 1);
    }
    let width = (4 * pipeline.threadExecutionWidth()).min(pipeline.maxTotalThreadsPerThreadgroup());
    encoder.dispatchThreads_threadsPerThreadgroup(
        MTLSize {
            width: cases.len(),
            height: 1,
            depth: 1,
        },
        MTLSize {
            width,
            height: 1,
            depth: 1,
        },
    );
    encoder.endEncoding();
    buffer.commit();
    buffer.waitUntilCompleted();
    if buffer.status() != MTLCommandBufferStatus::Completed {
        return Err(format!("Metal command failed: {:?}", buffer.error()).into());
    }

    // The command buffer finished and has initialized one u64 for every case.
    let result =
        unsafe { slice::from_raw_parts(output.contents().as_ptr().cast(), cases.len()).to_vec() };
    Ok((result, buffer.GPUEndTime() - buffer.GPUStartTime()))
}

fn next_bits(state: &mut u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state
}

fn operation_cases() -> Vec<Case> {
    let boundaries = [
        0,
        1,
        (1 << 52) - 1,
        1 << 52,
        0x3ca0_0000_0000_0000,
        0.5_f64.to_bits(),
        1.0_f64.to_bits(),
        1.0_f64.to_bits() + 1,
        2.0_f64.to_bits(),
        f64::MAX.to_bits(),
        f64::INFINITY.to_bits(),
        f64::NAN.to_bits(),
    ];
    let signed = boundaries
        .into_iter()
        .flat_map(|bits| [bits, bits | 1 << 63])
        .collect::<Vec<_>>();

    let mut state = 0xc15a_5eed_ba5e_f00d;
    let mut cases = Vec::new();
    for operation in 0..5 {
        for mode in 0..4 {
            for &a in &signed {
                for &b in &signed {
                    cases.push(Case {
                        a,
                        b,
                        operation,
                        mode,
                    });
                }
            }
            for index in 0..4096 {
                let mut a = next_bits(&mut state);
                let mut b = next_bits(&mut state);
                if index % 2 == 0 {
                    // Exercise nearby exponents as well as the full bit space.
                    let exponent = (1023 + index % 65 - 32) as u64;
                    let mantissa_and_sign = 0x800f_ffff_ffff_ffff;
                    a = (a & mantissa_and_sign) | (exponent << 52);
                    b = (b & mantissa_and_sign) | ((exponent - 1) << 52);
                }
                cases.push(Case {
                    a,
                    b,
                    operation,
                    mode,
                });
            }
        }
    }
    cases
}

fn check(cases: &[Case], actual: &[u64], expected: &[u64]) -> Result<(), Box<dyn Error>> {
    for ((case, &actual), &expected) in cases.iter().zip(actual).zip(expected) {
        // NaN payload propagation is outside this arithmetic probe.
        let both_nan = f64::from_bits(actual).is_nan() && f64::from_bits(expected).is_nan();
        if actual != expected && !both_nan {
            return Err(
                format!("Mismatch {case:016x?}: GPU {actual:016x}, CPU {expected:016x}").into(),
            );
        }
    }
    Ok(())
}

fn evaluate() -> Result<(), Box<dyn Error>> {
    let device =
        MTLCreateSystemDefaultDevice().ok_or("No Metal device is visible to this process")?;
    let queue = device
        .newCommandQueue()
        .ok_or("Metal did not create a command queue")?;
    let library =
        device.newLibraryWithSource_options_error(&NSString::from_str(METAL_SOURCE), None)?;
    let pipeline = |name| {
        let function = library
            .newFunctionWithName(&NSString::from_str(name))
            .ok_or("Missing Metal kernel")?;
        Ok::<_, Box<dyn Error>>(device.newComputePipelineStateWithFunction_error(&function)?)
    };

    println!("GPU: {}", device.name());
    let cases = operation_cases();
    let expected: Vec<_> = cases.iter().copied().map(native).collect();
    let checks = pipeline("check_cases")?;
    let (actual, _) = run_gpu(&device, &queue, &checks, &cases)?;
    check(&cases, &actual, &expected)?;
    println!(
        "{} scalar cases matched the ARM64 FP64 reference",
        cases.len()
    );

    let mut state = 0xab42_79ad_21e6_0498;
    let cases: Vec<_> = (0..SEQUENCE_CASES)
        .map(|index| {
            let mantissa = (1_u64 << 52) - 1;
            let a = (next_bits(&mut state) & mantissa) | 0x3fe0_0000_0000_0000;
            let b = (next_bits(&mut state) & (mantissa >> 4)) | 0x3ff0_0000_0000_0000;
            Case {
                a,
                b,
                operation: 0,
                mode: index as u32 & 3,
            }
        })
        .collect();
    let expected: Vec<_> = cases.iter().copied().map(native_sequence).collect();
    let sequence = pipeline("run_sequence")?;
    let (actual, _) = run_gpu(&device, &queue, &sequence, &cases)?;
    check(&cases, &actual, &expected)?;
    println!(
        "{} dependent sequences matched ({} operations each)",
        cases.len(),
        OPERATIONS_PER_SEQUENCE
    );

    let mut times = Vec::new();
    for _ in 0..7 {
        let (_, time) = autoreleasepool(|_| run_gpu(&device, &queue, &sequence, &cases))?;
        if !time.is_finite() || time <= 0.0 {
            return Err("Metal did not report a usable GPU timestamp".into());
        }
        times.push(time);
    }
    times.sort_by(f64::total_cmp);
    let median = times[times.len() / 2];
    println!(
        "Median GPU time: {:.3} ms (range {:.3}–{:.3} ms, {:.2} million operations/s)",
        median * 1000.0,
        times[0] * 1000.0,
        times[times.len() - 1] * 1000.0,
        (cases.len() as f64 * f64::from(OPERATIONS_PER_SEQUENCE)) / median / 1e6
    );
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    autoreleasepool(|_| {
        match std::env::args().skip(1).collect::<Vec<_>>().as_slice() {
            [] => evaluate(),
            #[cfg(feature = "rx0")]
            [mode] if mode == "rx0" => rx0::verify(),
            #[cfg(feature = "rx0")]
            [mode, count, seconds, group] if mode == "bench-rx0" => rx0::benchmark(
                count.parse()?,
                std::time::Duration::from_secs(seconds.parse()?),
                group.parse()?,
            ),
            #[cfg(feature = "rx0")]
            [mode, count, groups @ ..] if mode == "profile-rx0" => rx0::profile(
                count.parse()?,
                &groups.iter().map(|group| group.parse()).collect::<Result<Vec<_>, _>>()?,
            ),
            #[cfg(feature = "rx0")]
            [mode, address] if mode == "pool-check-sol" => rx0::pool_check(address),
            #[cfg(feature = "rx0")]
            [mode, address, seconds] if mode == "mine-sol" => rx0::mine_sol(
                address, std::time::Duration::from_secs(seconds.parse()?), stratum::UNMINEABLE, false,
            ),
            #[cfg(feature = "rx0")]
            [mode, address, seconds, endpoint] if mode == "mine-sol" => rx0::mine_sol(
                address, std::time::Duration::from_secs(seconds.parse()?), endpoint, false,
            ),
            #[cfg(feature = "rx0")]
            [mode, address, max_seconds] if mode == "mine-first-sol" => rx0::mine_sol(
                address, std::time::Duration::from_secs(max_seconds.parse()?), stratum::UNMINEABLE, true,
            ),
            _ => Err("Usage: randomx-metal-probe [rx0 | bench-rx0 COUNT SECONDS GROUP | profile-rx0 COUNT GROUP... | pool-check-sol ADDRESS | mine-sol ADDRESS SECONDS [HOST:PORT] | mine-first-sol ADDRESS MAX_SECONDS] (requires --features rx0)".into()),
        }
    })
}
