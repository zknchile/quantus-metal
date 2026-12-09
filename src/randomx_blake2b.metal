// Unkeyed BLAKE2b as specified by RFC 7693.
constant ulong blake_iv[8] = {
    0x6a09e667f3bcc908ul, 0xbb67ae8584caa73bul, 0x3c6ef372fe94f82bul, 0xa54ff53a5f1d36f1ul,
    0x510e527fade682d1ul, 0x9b05688c2b3e6c1ful, 0x1f83d9abfb41bd6bul, 0x5be0cd19137e2179ul,
};

constant uchar blake_sigma[10][16] = {
    { 0, 1, 2, 3, 4, 5, 6, 7, 8, 9,10,11,12,13,14,15},
    {14,10, 4, 8, 9,15,13, 6, 1,12, 0, 2,11, 7, 5, 3},
    {11, 8,12, 0, 5, 2,15,13,10,14, 3, 6, 7, 1, 9, 4},
    { 7, 9, 3, 1,13,12,11,14, 2, 6, 5,10, 4, 0,15, 8},
    { 9, 0, 5, 7, 2, 4,10,15,14, 1,11,12, 6, 8, 3,13},
    { 2,12, 6,10, 0,11, 8, 3, 4,13, 7, 5,15,14, 1, 9},
    {12, 5, 1,15,14,13, 4,10, 0, 7, 6, 3, 9, 2, 8,11},
    {13,11, 7,14,12, 1, 3, 9, 5, 0,15, 4, 8, 6, 2,10},
    { 6,15,14, 9,11, 3, 0, 8,12, 2,13, 7, 1, 4,10, 5},
    {10, 2, 8, 4, 7, 6, 1, 5,15,11, 9,14, 3,12,13, 0},
};

ulong rotr64(ulong v, uint shift) {
    return (v >> (shift & 63u)) | (v << ((64u - shift) & 63u));
}

void blake_init(thread ulong *h, uint size) {
    for (uint i = 0; i < 8; ++i) h[i] = blake_iv[i];
    h[0] ^= 0x01010000ul | size;
}

void blake_mix(thread ulong *v, uint a, uint b, uint c, uint d, ulong x, ulong y) {
    v[a] += v[b] + x;
    v[d] = rotr64(v[d] ^ v[a], 32);
    v[c] += v[d];
    v[b] = rotr64(v[b] ^ v[c], 24);
    v[a] += v[b] + y;
    v[d] = rotr64(v[d] ^ v[a], 16);
    v[c] += v[d];
    v[b] = rotr64(v[b] ^ v[c], 63);
}

void blake_block(thread ulong *h, thread const ulong *message, uint length, bool final_block) {
    ulong v[16];
    for (uint i = 0; i < 8; ++i) {
        v[i] = h[i];
        v[i + 8] = blake_iv[i];
    }
    v[12] ^= length;
    if (final_block) v[14] = ~v[14];

    for (uint round = 0; round < 12; ++round) {
        constant const uchar *s = blake_sigma[round % 10];
        blake_mix(v, 0, 4, 8, 12, message[s[0]], message[s[1]]);
        blake_mix(v, 1, 5, 9, 13, message[s[2]], message[s[3]]);
        blake_mix(v, 2, 6, 10, 14, message[s[4]], message[s[5]]);
        blake_mix(v, 3, 7, 11, 15, message[s[6]], message[s[7]]);
        blake_mix(v, 0, 5, 10, 15, message[s[8]], message[s[9]]);
        blake_mix(v, 1, 6, 11, 12, message[s[10]], message[s[11]]);
        blake_mix(v, 2, 7, 8, 13, message[s[12]], message[s[13]]);
        blake_mix(v, 3, 4, 9, 14, message[s[14]], message[s[15]]);
    }
    for (uint i = 0; i < 8; ++i) h[i] ^= v[i] ^ v[i + 8];
}

void blake_input(device const uchar *input, uint length, thread ulong *h) {
    blake_init(h, 64);
    uint consumed = 0;
    do {
        ulong message[16] = {};
        uint count = min(length - consumed, 128u);
        for (uint i = 0; i < count; ++i) {
            message[i >> 3] |= ulong(input[consumed + i]) << ((i & 7u) * 8);
        }
        consumed += count;
        blake_block(h, message, consumed, consumed == length);
    } while (consumed < length);
}

void blake_registers(thread const ulong *registers, uint output_size, thread ulong *h) {
    blake_init(h, output_size);
    blake_block(h, registers, 128, false);
    blake_block(h, registers + 16, 256, true);
}
