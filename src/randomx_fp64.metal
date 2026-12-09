#include <metal_stdlib>
using namespace metal;

constant ulong sign_bit = 1ul << 63;
constant ulong hidden_bit = 1ul << 52;
constant ulong fraction_mask = hidden_bit - 1;
constant ulong infinity = 0x7ff0000000000000ul;
constant ulong quiet_nan = 0x7ff8000000000000ul;

struct Parts {
    ulong significand;
    int exponent;
};

// Decode a finite, nonzero number into a 53-bit normalized significand.
Parts decode(ulong magnitude) {
    int biased = int(magnitude >> 52);
    ulong fraction = magnitude & fraction_mask;
    if (biased != 0) {
        return {hidden_bit | fraction, biased - 1023};
    }
    uint shift = clz(fraction) - 11;
    return {fraction << shift, -1022 - int(shift)};
}

ulong shift_right_jam(ulong value, uint shift) {
    if (shift == 0) return value;
    if (shift >= 64) return ulong(value != 0);
    return (value >> shift) | ulong((value << (64 - shift)) != 0);
}

// Three low bits retain guard, round and sticky information.
// Modes match RandomX: nearest-even, down, up, toward zero.
ulong pack(ulong sign, int exponent, ulong extended, uint mode) {
    if (exponent < -1022) {
        extended = shift_right_jam(extended, uint(-1022 - exponent));
        exponent = -1022;
    }

    ulong tail = extended & 7ul;
    ulong fraction = extended >> 3;
    bool increase = mode == 0
        ? tail > 4 || (tail == 4 && (fraction & 1ul))
        : tail != 0 && ((mode == 1 && sign != 0) || (mode == 2 && sign == 0));
    fraction += ulong(increase);

    if (fraction >= 2 * hidden_bit) {
        fraction >>= 1;
        ++exponent;
    }
    if (exponent > 1023) {
        bool to_infinity = mode == 0 || (mode == 1 && sign != 0) || (mode == 2 && sign == 0);
        return sign | (to_infinity ? infinity : infinity - 1);
    }
    ulong biased = fraction < hidden_bit ? 0ul : ulong(exponent + 1023);
    return sign | (biased << 52) | (fraction & fraction_mask);
}

ulong add(ulong a, ulong b, uint mode) {
    ulong mag_a = a & ~sign_bit;
    ulong mag_b = b & ~sign_bit;
    if (mag_a > infinity || mag_b > infinity) return quiet_nan;
    if (mag_a == infinity && mag_b == infinity && a != b) return quiet_nan;
    if (mag_a == infinity || mag_b == 0) {
        if (mag_a == 0 && a != b) return mode == 1 ? sign_bit : 0ul;
        return a;
    }
    if (mag_b == infinity || mag_a == 0) return b;

    if (mag_a < mag_b) {
        ulong tmp = a;
        a = b;
        b = tmp;
        mag_a = a & ~sign_bit;
        mag_b = b & ~sign_bit;
    }
    Parts lhs = decode(mag_a);
    Parts rhs = decode(mag_b);
    ulong left = lhs.significand << 3;
    ulong right = shift_right_jam(rhs.significand << 3, uint(lhs.exponent - rhs.exponent));
    if ((a ^ b) & sign_bit) {
        left -= right;
        if (left == 0) return mode == 1 ? sign_bit : 0ul;
        uint shift = clz(left) - 8;
        left <<= shift;
        lhs.exponent -= int(shift);
    } else {
        left += right;
        if (left & (hidden_bit << 4)) {
            left = shift_right_jam(left, 1);
            ++lhs.exponent;
        }
    }
    return pack(a & sign_bit, lhs.exponent, left, mode);
}

ulong multiply(ulong a, ulong b, uint mode) {
    ulong sign = (a ^ b) & sign_bit;
    ulong mag_a = a & ~sign_bit;
    ulong mag_b = b & ~sign_bit;
    if (mag_a > infinity || mag_b > infinity) return quiet_nan;
    if ((mag_a == infinity && mag_b == 0) || (mag_b == infinity && mag_a == 0)) return quiet_nan;
    if (mag_a == infinity || mag_b == infinity) return sign | infinity;
    if (mag_a == 0 || mag_b == 0) return sign;

    Parts lhs = decode(mag_a);
    Parts rhs = decode(mag_b);
    ulong low_a = uint(lhs.significand);
    ulong low_b = uint(rhs.significand);
    ulong high_a = lhs.significand >> 32;
    ulong high_b = rhs.significand >> 32;
    ulong low_product = low_a * low_b;
    ulong middle = (low_product >> 32) + high_a * low_b + low_a * high_b;
    ulong high = high_a * high_b + (middle >> 32);
    ulong low = (middle << 32) | uint(low_product);

    bool carry = (high & (1ul << 41)) != 0;
    uint shift = carry ? 50u : 49u;
    ulong extended = (high << (64 - shift)) | shift_right_jam(low, shift);
    return pack(sign, lhs.exponent + rhs.exponent + int(carry), extended, mode);
}

ulong divide(ulong a, ulong b, uint mode) {
    ulong sign = (a ^ b) & sign_bit;
    ulong mag_a = a & ~sign_bit;
    ulong mag_b = b & ~sign_bit;
    if (mag_a > infinity || mag_b > infinity) return quiet_nan;
    if ((mag_a == infinity && mag_b == infinity) || (mag_a == 0 && mag_b == 0)) return quiet_nan;
    if (mag_a == infinity || mag_b == 0) return sign | infinity;
    if (mag_b == infinity || mag_a == 0) return sign;

    Parts lhs = decode(mag_a);
    Parts rhs = decode(mag_b);
    int exponent = lhs.exponent - rhs.exponent;
    ulong remainder = lhs.significand;
    if (remainder < rhs.significand) {
        remainder <<= 1;
        --exponent;
    }
    // Generate two quotient bits per pass. The scaled remainder fits in 55 bits.
    ulong quotient = 0;
    ulong once = rhs.significand;
    ulong twice = once << 1;
    ulong three_times = once + twice;
    for (uint digit = 0; digit < 29; ++digit) {
        bool high = remainder >= twice;
        bool low = remainder >= (high ? three_times : once);
        ulong consumed = high ? twice : 0ul;
        consumed += low ? once : 0ul;
        quotient = (quotient << 2) | (ulong(high) << 1) | ulong(low);
        remainder = (remainder - consumed) << 2;
    }
    // The first radix-4 digit has only one significant bit. Fold the extra
    // low bit into sticky so pack receives 53 significand bits and three tail bits.
    return pack(sign, exponent, shift_right_jam(quotient | ulong(remainder != 0), 1), mode);
}

ulong square_root(ulong value, uint mode) {
    ulong magnitude = value & ~sign_bit;
    if (magnitude == 0) return value;
    if ((value & sign_bit) || magnitude > infinity) return quiet_nan;
    if (magnitude == infinity) return infinity;

    Parts input = decode(magnitude);
    int odd = input.exponent & 1;
    ulong significand = input.significand << odd;
    // Integer sqrt of significand * 2^58, with two root bits per pass.
    ulong root = 0;
    ulong remainder = 0;
    for (int group = 27; group >= 0; --group) {
        // The lowest nonzero nibble can straddle the 58 zero padding bits.
        uint digit = group >= 15 ? uint((significand >> (4 * group - 58)) & 15ul)
                   : group == 14 ? uint((significand << 2) & 15ul) : 0u;
        remainder = (remainder << 4) | digit;
        ulong base = root << 3;
        ulong trial2 = (base << 1) + 4ul;
        bool high = remainder >= trial2;
        ulong trial13 = high ? base + (base << 1) + 9ul : base + 1ul;
        bool low = remainder >= trial13;
        remainder -= low ? trial13 : (high ? trial2 : 0ul);
        root = (root << 2) | (ulong(high) << 1) | ulong(low);
    }
    return pack(0, (input.exponent - odd) / 2, root | ulong(remainder != 0), mode);
}

struct Case {
    ulong a;
    ulong b;
    uint operation;
    uint mode;
};

kernel void check_cases(device const Case *cases [[buffer(0)]],
                        device ulong *output [[buffer(1)]],
                        uint index [[thread_position_in_grid]]) {
    Case item = cases[index];
    switch (item.operation) {
        case 0: output[index] = add(item.a, item.b, item.mode); break;
        case 1: output[index] = add(item.a, item.b ^ sign_bit, item.mode); break;
        case 2: output[index] = multiply(item.a, item.b, item.mode); break;
        case 3: output[index] = divide(item.a, item.b, item.mode); break;
        case 4: output[index] = square_root(item.a, item.mode); break;
    }
}

kernel void run_sequence(device const Case *cases [[buffer(0)]],
                         device ulong *output [[buffer(1)]],
                         uint index [[thread_position_in_grid]]) {
    Case item = cases[index];
    ulong state = item.a;
    // Match the relative opcode weights in RandomX v1. This is a dependent
    // arithmetic sequence without the VM's memory accesses or branches.
    for (uint step = 0; step < 4; ++step) {
        uint mode = (item.mode + step) & 3u;
        for (uint i = 0; i < 21; ++i) {
            state = add(state, item.b, mode);
            state = add(state, item.b ^ sign_bit, mode);
        }
        for (uint i = 0; i < 32; ++i) state = multiply(state, item.b, mode);
        for (uint i = 0; i < 4; ++i) state = divide(state, item.b, mode);
        for (uint i = 0; i < 6; ++i) state = square_root(state, mode);
    }
    output[index] = state;
}
