// RandomX v1 VM, using the opcode layout and frequency table in sections 4–5.
enum Opcode : uchar {
    IADD_RS, IADD_M, ISUB_R, ISUB_M, IMUL_R, IMUL_M, IMULH_R, IMULH_M, ISMULH_R, ISMULH_M, IMUL_RCP, INEG_R, IXOR_R, IXOR_M, IROR_R, IROL_R, ISWAP_R, FSWAP_R, FADD_R, FADD_M, FSUB_R, FSUB_M, FSCAL_R, FMUL_R, FDIV_M, FSQRT_R, CBRANCH, CFROUND, ISTORE, NOP,
};

constant Opcode opcodes[256] = {
    IADD_RS, IADD_RS, IADD_RS, IADD_RS, IADD_RS, IADD_RS, IADD_RS, IADD_RS,
    IADD_RS, IADD_RS, IADD_RS, IADD_RS, IADD_RS, IADD_RS, IADD_RS, IADD_RS,
    IADD_M, IADD_M, IADD_M, IADD_M, IADD_M, IADD_M, IADD_M, ISUB_R,
    ISUB_R, ISUB_R, ISUB_R, ISUB_R, ISUB_R, ISUB_R, ISUB_R, ISUB_R,
    ISUB_R, ISUB_R, ISUB_R, ISUB_R, ISUB_R, ISUB_R, ISUB_R, ISUB_M,
    ISUB_M, ISUB_M, ISUB_M, ISUB_M, ISUB_M, ISUB_M, IMUL_R, IMUL_R,
    IMUL_R, IMUL_R, IMUL_R, IMUL_R, IMUL_R, IMUL_R, IMUL_R, IMUL_R,
    IMUL_R, IMUL_R, IMUL_R, IMUL_R, IMUL_R, IMUL_R, IMUL_M, IMUL_M,
    IMUL_M, IMUL_M, IMULH_R, IMULH_R, IMULH_R, IMULH_R, IMULH_M, ISMULH_R,
    ISMULH_R, ISMULH_R, ISMULH_R, ISMULH_M, IMUL_RCP, IMUL_RCP, IMUL_RCP, IMUL_RCP,
    IMUL_RCP, IMUL_RCP, IMUL_RCP, IMUL_RCP, INEG_R, INEG_R, IXOR_R, IXOR_R,
    IXOR_R, IXOR_R, IXOR_R, IXOR_R, IXOR_R, IXOR_R, IXOR_R, IXOR_R,
    IXOR_R, IXOR_R, IXOR_R, IXOR_R, IXOR_R, IXOR_M, IXOR_M, IXOR_M,
    IXOR_M, IXOR_M, IROR_R, IROR_R, IROR_R, IROR_R, IROR_R, IROR_R,
    IROR_R, IROR_R, IROL_R, IROL_R, ISWAP_R, ISWAP_R, ISWAP_R, ISWAP_R,
    FSWAP_R, FSWAP_R, FSWAP_R, FSWAP_R, FADD_R, FADD_R, FADD_R, FADD_R,
    FADD_R, FADD_R, FADD_R, FADD_R, FADD_R, FADD_R, FADD_R, FADD_R,
    FADD_R, FADD_R, FADD_R, FADD_R, FADD_M, FADD_M, FADD_M, FADD_M,
    FADD_M, FSUB_R, FSUB_R, FSUB_R, FSUB_R, FSUB_R, FSUB_R, FSUB_R,
    FSUB_R, FSUB_R, FSUB_R, FSUB_R, FSUB_R, FSUB_R, FSUB_R, FSUB_R,
    FSUB_R, FSUB_M, FSUB_M, FSUB_M, FSUB_M, FSUB_M, FSCAL_R, FSCAL_R,
    FSCAL_R, FSCAL_R, FSCAL_R, FSCAL_R, FMUL_R, FMUL_R, FMUL_R, FMUL_R,
    FMUL_R, FMUL_R, FMUL_R, FMUL_R, FMUL_R, FMUL_R, FMUL_R, FMUL_R,
    FMUL_R, FMUL_R, FMUL_R, FMUL_R, FMUL_R, FMUL_R, FMUL_R, FMUL_R,
    FMUL_R, FMUL_R, FMUL_R, FMUL_R, FMUL_R, FMUL_R, FMUL_R, FMUL_R,
    FMUL_R, FMUL_R, FMUL_R, FMUL_R, FDIV_M, FDIV_M, FDIV_M, FDIV_M,
    FSQRT_R, FSQRT_R, FSQRT_R, FSQRT_R, FSQRT_R, FSQRT_R, CBRANCH, CBRANCH,
    CBRANCH, CBRANCH, CBRANCH, CBRANCH, CBRANCH, CBRANCH, CBRANCH, CBRANCH,
    CBRANCH, CBRANCH, CBRANCH, CBRANCH, CBRANCH, CBRANCH, CBRANCH, CBRANCH,
    CBRANCH, CBRANCH, CBRANCH, CBRANCH, CBRANCH, CBRANCH, CBRANCH, CFROUND,
    ISTORE, ISTORE, ISTORE, ISTORE, ISTORE, ISTORE, ISTORE, ISTORE,
    ISTORE, ISTORE, ISTORE, ISTORE, ISTORE, ISTORE, ISTORE, ISTORE,
};

constant uint l1_mask = 0x3ff8;
constant uint l2_mask = 0x3fff8;
constant uint l3_mask = 0x1ffff8;
constant uint l3_line_mask = 0x1fffc0;
constant uint dataset_line_mask = 0x7fffffc0;
constant uint dataset_chunk_words = (1u << 30) / 8;

struct Instruction {
    ulong immediate;
    uint mask;
    uint fields;
};

ulong reciprocal(uint divisor) {
    uint shift = 32 - clz(divisor);
    ulong half_range = 1ul << 63;
    return ((half_range / divisor) << shift) + (((half_range % divisor) << shift) / divisor);
}

void decode_program(thread const ulong *words, device Instruction *code, uint stride) {
    short last_write[8] = {-1,-1,-1,-1,-1,-1,-1,-1};
    for (short pc = 0; pc < 256; ++pc) {
        ulong word = words[pc];
        uint imm = uint(word >> 32);
        uint modifier = uint(word >> 24) & 255;
        uchar dst = uchar((word >> 8) & 7);
        uchar src = uchar((word >> 16) & 7);
        Opcode op = opcodes[word & 255ul];
        ulong immediate = as_type<ulong>(long(as_type<int>(imm)));
        uint mask = 0;
        uint target = 0;
        uint shift = 0;
        uint local_mask = (modifier & 3) ? l1_mask : l2_mask;

        switch (op) {
            case IADD_RS:
                shift = (modifier >> 2) & 3;
                if (dst != 5) immediate = 0;
                last_write[dst] = pc;
                break;
            case IADD_M: case ISUB_M: case IMUL_M: case IMULH_M: case ISMULH_M: case IXOR_M:
                mask = dst == src ? l3_mask : local_mask;
                last_write[dst] = pc;
                break;
            case ISUB_R: case IMUL_R: case IMULH_R: case ISMULH_R:
            case INEG_R: case IXOR_R: case IROR_R: case IROL_R:
                last_write[dst] = pc;
                break;
            case IMUL_RCP:
                if ((imm & (imm - 1u)) == 0) {
                    op = NOP;
                } else {
                    op = IMUL_R;
                    src = dst;
                    immediate = reciprocal(imm);
                    last_write[dst] = pc;
                }
                break;
            case ISWAP_R:
                if (dst == src) {
                    op = NOP;
                } else {
                    last_write[dst] = pc;
                    last_write[src] = pc;
                }
                break;
            case FADD_M: case FSUB_M: case FDIV_M:
                mask = local_mask;
                break;
            case ISTORE:
                mask = (modifier >> 4) < 14 ? local_mask : l3_mask;
                break;
            case CBRANCH:
                shift = (modifier >> 4) + 8;
                target = uint(last_write[dst] + 1);
                immediate = (immediate | (1ul << shift)) & ~(1ul << (shift - 1));
                mask = 255u << shift;
                for (uint i = 0; i < 8; ++i) last_write[i] = pc;
                break;
            default:
                break;
        }
        uint fields = uint(op) | (uint(dst) << 8) | (uint(src) << 11) | (shift << 14) | (target << 19);
        code[uint(pc) * stride] = {immediate, mask, fields};
    }
}

ulong mul_high(ulong a, ulong b) {
    ulong lo_a = uint(a);
    ulong lo_b = uint(b);
    ulong hi_a = a >> 32;
    ulong hi_b = b >> 32;
    ulong first = hi_a * lo_b + ((lo_a * lo_b) >> 32);
    ulong second = lo_a * hi_b + uint(first);
    return hi_a * hi_b + (first >> 32) + (second >> 32);
}

ulong signed_mul_high(ulong a, ulong b) {
    return mul_high(a, b) - ((a & sign_bit) ? b : 0ul) - ((b & sign_bit) ? a : 0ul);
}

ulong signed32_to_fp64(uint bits) {
    ulong sign = ulong(bits & 0x80000000u) << 32;
    uint magnitude = sign ? 0u - bits : bits;
    if (magnitude == 0) return 0;
    uint exponent = 31 - clz(magnitude);
    return sign | (ulong(exponent + 1023) << 52)
        | ((ulong(magnitude) << (52 - exponent)) & fraction_mask);
}

ulong2 load_float_pair(ulong word) {
    return ulong2(signed32_to_fp64(uint(word)), signed32_to_fp64(uint(word >> 32)));
}

ulong exponent_mask(ulong entropy) {
    return (entropy & 0x3ffffful) | ((0x300ul | ((entropy >> 60) << 4)) << 52);
}

ulong2 make_e_pair(ulong2 pair, ulong2 masks) {
    return (pair & ulong2((1ul << 56) - 1)) | masks;
}

void execute_program(device const Instruction *code, uint stride, thread ulong *registers,
                     device ulong *scratchpad, ulong2 masks, thread uint &rounding) {
    thread ulong *r = registers;
    thread ulong2 *f = reinterpret_cast<thread ulong2 *>(registers + 8);
    thread ulong2 *e = reinterpret_cast<thread ulong2 *>(registers + 16);
    thread const ulong2 *a = reinterpret_cast<thread const ulong2 *>(registers + 24);

    for (int pc = 0; pc < 256; ++pc) {
        Instruction ins = code[uint(pc) * stride];
        uint op = ins.fields & 255u;
        uint dst = (ins.fields >> 8) & 7u;
        uint src = (ins.fields >> 11) & 7u;
        ulong imm = ins.immediate;
        ulong operand = dst == src ? imm : r[src];
        uint offset = uint(r[src] + imm) & ins.mask;
        uint int_offset = ins.mask == l3_mask ? (uint(imm) & l3_mask) : offset;
        uint fp_dst = dst & 3;
        uint fp_src = src & 3;
        ulong2 rhs;
        switch (op) {
            case IADD_RS: r[dst] += (r[src] << ((ins.fields >> 14) & 31u)) + imm; break;
            case IADD_M: r[dst] += scratchpad[int_offset / 8]; break;
            case ISUB_R: r[dst] -= operand; break;
            case ISUB_M: r[dst] -= scratchpad[int_offset / 8]; break;
            case IMUL_R: r[dst] *= operand; break;
            case IMUL_M: r[dst] *= scratchpad[int_offset / 8]; break;
            case IMULH_R: r[dst] = mul_high(r[dst], r[src]); break;
            case IMULH_M: r[dst] = mul_high(r[dst], scratchpad[int_offset / 8]); break;
            case ISMULH_R: r[dst] = signed_mul_high(r[dst], r[src]); break;
            case ISMULH_M: r[dst] = signed_mul_high(r[dst], scratchpad[int_offset / 8]); break;
            case INEG_R: r[dst] = 0ul - r[dst]; break;
            case IXOR_R: r[dst] ^= operand; break;
            case IXOR_M: r[dst] ^= scratchpad[int_offset / 8]; break;
            case IROR_R: r[dst] = rotr64(r[dst], uint(operand) & 63u); break;
            case IROL_R: r[dst] = rotr64(r[dst], 64u - (uint(operand) & 63u)); break;
            case ISWAP_R: {
                ulong temp = r[dst];
                r[dst] = r[src];
                r[src] = temp;
                break;
            }
            case FSWAP_R:
                if (dst < 4) f[dst] = f[dst].yx;
                else e[dst - 4] = e[dst - 4].yx;
                break;
            case FADD_R: case FSUB_R: case FADD_M: case FSUB_M:
                rhs = op == FADD_R || op == FSUB_R ? a[fp_src] : load_float_pair(scratchpad[offset / 8]);
                if (op == FSUB_R || op == FSUB_M) rhs ^= ulong2(sign_bit);
                f[fp_dst] = ulong2(add(f[fp_dst].x, rhs.x, rounding), add(f[fp_dst].y, rhs.y, rounding));
                break;
            case FSCAL_R: f[fp_dst] ^= ulong2(0x80f0000000000000ul); break;
            case FMUL_R:
                e[fp_dst] = ulong2(multiply(e[fp_dst].x, a[fp_src].x, rounding),
                                   multiply(e[fp_dst].y, a[fp_src].y, rounding));
                break;
            case FDIV_M:
                rhs = make_e_pair(load_float_pair(scratchpad[offset / 8]), masks);
                e[fp_dst] = ulong2(divide(e[fp_dst].x, rhs.x, rounding), divide(e[fp_dst].y, rhs.y, rounding));
                break;
            case FSQRT_R:
                e[fp_dst] = ulong2(square_root(e[fp_dst].x, rounding), square_root(e[fp_dst].y, rounding));
                break;
            case CBRANCH:
                r[dst] += imm;
                if ((r[dst] & ins.mask) == 0) pc = int(ins.fields >> 19) - 1;
                break;
            case CFROUND: rounding = uint(rotr64(r[src], uint(imm) & 63u)) & 3u; break;
            case ISTORE: scratchpad[(uint(r[dst] + imm) & ins.mask) / 8] = r[src]; break;
            default: break;
        }
    }
}

struct HashState {
    ulong seed[8];
    ulong registers[32];
    uint rounding;
};

struct HashInput {
    uint offset;
    uint length;
};

kernel void rx0_initialize(device const uchar *input [[buffer(0)]],
                           device const HashInput *inputs [[buffer(1)]],
                           device ulong *scratchpads [[buffer(2)]],
                           device HashState *states [[buffer(3)]],
                           uint slot [[thread_position_in_grid]]) {
    device HashState &state = states[slot];
    ulong seed[8];
    blake_input(input + inputs[slot].offset, inputs[slot].length, seed);
    fill_scratchpad(seed, scratchpads + slot * scratchpad_blocks * 8u);
    for (uint i = 0; i < 8; ++i) state.seed[i] = seed[i];
    state.rounding = 0;
}

// The interpreter reuses the decoded instructions 2048 times. Store adjacent
// hashes together at each instruction index, and keep generation out of the VM.
kernel void rx0_prepare(device const HashState *states [[buffer(0)]],
                        device Instruction *code [[buffer(1)]],
                        device ulong *configuration [[buffer(2)]],
                        uint slot [[thread_position_in_grid]],
                        uint grid [[threads_per_grid]]) {
    ulong seed[8];
    for (uint i = 0; i < 8; ++i) seed[i] = states[slot].seed[i];
    ulong program[272];
    fill_program(seed, program);
    decode_program(program + 16, code + slot, grid);
    for (uint i = 0; i < 16; ++i) configuration[slot * 16 + i] = program[i];
}

[[max_total_threads_per_threadgroup(32)]]
kernel void rx0_program(device const ulong *dataset0 [[buffer(0)]],
                        device const ulong *dataset1 [[buffer(1)]],
                        device const ulong *dataset2 [[buffer(2)]],
                        device ulong *scratchpads [[buffer(3)]],
                        device HashState *states [[buffer(4)]],
                        device const Instruction *programs [[buffer(5)]],
                        device const ulong *configuration [[buffer(6)]],
                        uint slot [[thread_position_in_grid]],
                        uint grid [[threads_per_grid]]) {
    device ulong *scratchpad = scratchpads + slot * scratchpad_blocks * 8u;
    device HashState &state = states[slot];
    device const ulong *program = configuration + slot * 16;
    device const Instruction *code = programs + slot;
    uint rounding = state.rounding;

    alignas(16) ulong registers[32] = {};
    thread ulong2 *f = reinterpret_cast<thread ulong2 *>(registers + 8);
    thread ulong2 *e = reinterpret_cast<thread ulong2 *>(registers + 16);
    for (uint i = 0; i < 8; ++i) {
        registers[24 + i] = (((program[i] >> 59) + 1023ul) << 52) | (program[i] & fraction_mask);
    }

    uint ma = uint(program[8]) & dataset_line_mask;
    uint mx = uint(program[10]);
    uint selects = uint(program[12]);
    uint read0 = (selects & 1u);
    uint read1 = 2 + ((selects >> 1) & 1u);
    uint read2 = 4 + ((selects >> 2) & 1u);
    uint read3 = 6 + ((selects >> 3) & 1u);
    uint dataset_offset = uint(program[13] % 524288ul) * 64;
    ulong2 masks = ulong2(exponent_mask(program[14]), exponent_mask(program[15]));

    uint sp0 = mx;
    uint sp1 = ma;
    for (uint iteration = 0; iteration < 2048; ++iteration) {
        ulong mix = registers[read0] ^ registers[read1];
        sp0 = (sp0 ^ uint(mix)) & l3_line_mask;
        sp1 = (sp1 ^ uint(mix >> 32)) & l3_line_mask;
        for (uint i = 0; i < 8; ++i) registers[i] ^= scratchpad[sp0 / 8 + i];
        for (uint i = 0; i < 4; ++i) {
            f[i] = load_float_pair(scratchpad[sp1 / 8 + i]);
            e[i] = make_e_pair(load_float_pair(scratchpad[sp1 / 8 + 4 + i]), masks);
        }
        execute_program(code, grid, registers, scratchpad, masks, rounding);

        mx = (mx ^ uint(registers[read2] ^ registers[read3])) & dataset_line_mask;
        uint dataset_index = (dataset_offset + ma) / 8;
        uint chunk = dataset_index / dataset_chunk_words;
        uint index = dataset_index % dataset_chunk_words;
        device const ulong *line = (chunk == 0 ? dataset0 : (chunk == 1 ? dataset1 : dataset2)) + index;
        for (uint i = 0; i < 8; ++i) {
            registers[i] ^= line[i];
            scratchpad[sp1 / 8 + i] = registers[i];
        }
        uint swap = mx;
        mx = ma;
        ma = swap;
        for (uint i = 0; i < 4; ++i) {
            f[i] ^= e[i];
            scratchpad[sp0 / 8 + 2 * i] = f[i].x;
            scratchpad[sp0 / 8 + 2 * i + 1] = f[i].y;
        }
        sp0 = 0;
        sp1 = 0;
    }
    for (uint i = 0; i < 32; ++i) state.registers[i] = registers[i];
    ulong seed[8];
    blake_registers(registers, 64, seed);
    for (uint i = 0; i < 8; ++i) state.seed[i] = seed[i];
    state.rounding = rounding;
}

kernel void rx0_finalize(device const ulong *scratchpads [[buffer(0)]],
                         device const HashState *states [[buffer(1)]],
                         device ulong *result [[buffer(2)]],
                         uint slot [[thread_position_in_grid]]) {
    ulong registers[32];
    for (uint i = 0; i < 24; ++i) registers[i] = states[slot].registers[i];
    hash_scratchpad(scratchpads + slot * scratchpad_blocks * 8u, registers + 24);
    ulong hash[8];
    blake_registers(registers, 32, hash);
    for (uint i = 0; i < 4; ++i) result[4 * slot + i] = hash[i];
}
