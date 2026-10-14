# ATRAC3 in RIFF/WAVE (AT3) and the PSP sceAtrac buffer API: decoder specification

## Provenance

- **Status:** Prose specification written from behavioural reading; contains no source code.
- **Date:** 2026-10-13
- **Author role:** the spec author of a two-session clean room for Kumquat (the PSP emulator), approved on 2026-10-13.
- **Reference implementation read (behaviour only):** FFmpeg n7.1, commit `b08d7969c550a804a59511c7b83f2dd8cc0499b8` (LGPL-2.1). Files read:
  - `libavcodec/atrac.c`, `libavcodec/atrac.h`, `libavcodec/atrac3.c`, `libavcodec/atrac3data.h`
  - `libavformat/riff.c`, `libavformat/riffdec.c`, `libavformat/wavdec.c`
  - `libavutil/tx.h` and `libavutil/tx_template.c`, read only to pin down the sign and phase convention of the inverse MDCT
- **Public documents consulted:**
  - MultimediaWiki, ATRAC3: https://wiki.multimedia.cx/index.php/ATRAC3 (raw text fetched; flavour table, bitstream overview, Huffman code lists, QMF half-window, MDCT window formulas)
  - MultimediaWiki, RealAudio atrc: https://wiki.multimedia.cx/index.php/RealAudio_atrc (RealMedia extradata and scrambling)
  - Wikipedia, ATRAC: https://en.wikipedia.org/wiki/ATRAC (band split, LP2/LP4 bitrates, joint stereo)
  - PSPSDK (open-source homebrew SDK) documentation for `pspatrac3.h`: https://freeshell.de/~sven/pspsdk/pspatrac3_8h.html (function and parameter descriptions)
  - HCS64 forum, VGMToolbox thread, post by bnnm, 2017-03-10: https://www.hcs64.com/mboard/forum.php?showthread=22580&showpage=26 (AT3 skip samples in `fact`, loop points are absolute)
  - HCS64 forum, "adjusting an AT3 header": https://hcs64.com/mboard/forum.php?showpage=0&showthread=42864 (consulted; it covers ATRAC3plus and contributes nothing used here)
  - Doom9 forum, "ATRAC3Plus .WAV files: how to unbork them": https://forum.doom9.org/archive/index.php/t-182936.html (consulted via a search summary: the at3tool `fact` chunk is 8 bytes, or 12 for 48 kHz AT3+)
  - un4seen BASS documentation, TAG_SMPL_LOOP: https://www.un4seen.com/doc/bass/TAG_SMPL_LOOP.html (standard RIFF `smpl` loop record; the end sample is played)
  - OpenMPT issue 355 and the KVR forum (via search summary): `smpl` loop points count samples, not bytes, and the end point is inclusive
- **Unreachable:** psdevwiki.com returned HTTP 403 to every request. Its PSP wiki has no AT3 page (the Wayback CDX index shows only a red link, `psp/edit/At3?redlink=1`). The archived PS3 "Multimedia Formats and Tools" page has no AT3 header detail. No uofw material was used. No PSP emulator source or documentation was read; emulator pages that turned up in search results were deliberately not opened.
- **Worked examples:** every number in the examples was computed by a Python checker I wrote from this document's own formulas. FFmpeg was not run.
- **Companion file:** `atrac3-tables.md` holds the large tables: Huffman books T1, scale factors T2, the full 512-point window T6, the 48 QMF taps T5, and others.

Source tags used throughout:
- **[FF]** FFmpeg behaviour, as above.
- **[MMW]** MultimediaWiki ATRAC3.
- **[MMW-RA]** MultimediaWiki RealAudio atrc.
- **[WP]** Wikipedia.
- **[PSPSDK]** the pspatrac3.h documentation.
- **[HCS]** the HCS64 forum post.
- **[D9]** Doom9.
- **[RIFF]** the BASS/OpenMPT/KVR descriptions of the standard RIFF `smpl` chunk.
- **[CALC]** derived or computed by me from the stated formulas.

Conventions:
- All multi-byte RIFF fields are little-endian.
- Inside an ATRAC3 frame, bits are read most-significant-bit first, starting from the first byte of the region being read ("big-endian bit order") [FF].
- "u*n*" means an unsigned *n*-bit field. "s*n*" means a two's-complement signed *n*-bit field.

---

## 0. Scope

**In scope:**
- ATRAC3 at 44 100 Hz in a RIFF/WAVE container with format tag 0x0270.
- Stereo at 66 kbps, which uses joint stereo, and at 105 and 132 kbps, which use independent channels.
- Mono with the same per-channel frame sizes. This comes for free.
- The PSP sceAtrac API, insofar as public documentation allows.

**Out of scope, listed for later:**
- **94 kbps joint stereo** (272-byte frames) and **146 / 176 / 264 / 352 kbps** (424 / 512 / 768 / 1024-byte frames) [MMW]. FFmpeg's RIFF path refuses these frame sizes: it accepts only 96, 152 or 192 bytes per channel, times the frame factor [FF]. The bitstream is the same as described here, so they would probably decode, but this is not verified.
- **ATRAC3 in RealMedia.** It uses big-endian 10- or 12-byte extradata and a scrambled bitstream (§3.1) [MMW-RA][FF].
- **ATRAC3 in OpenMG (.oma/.aa3).**
- **"ATRAC3 AL"**, a variant FFmpeg decodes without fixed per-channel sizes [FF].
- **Multichannel joint stereo**, meaning more than one channel pair [FF].
- **ATRAC3plus.** sceAtrac also plays it, but it is a different codec and is identified inside WAVE by a WAVE_FORMAT_EXTENSIBLE subformat GUID [FF].

---

## 1. Container: RIFF/WAVE "AT3"

### 1.1 Chunk walk

The file is a standard RIFF file:
- the 4-byte tag `RIFF`
- u32 RIFF size
- the 4-byte tag `WAVE`
- a sequence of chunks, each made of a 4-byte tag, a u32 payload size, then the payload

A payload of odd length is followed by one pad byte (standard RIFF).

Chunks may appear in any order, but `fmt ` precedes `data` in practice. FFmpeg rejects a non-seekable stream whose `data` comes before `fmt ` [FF]. Chunks that matter here: `fmt `, `fact`, `smpl` and `data`. Skip unknown chunks such as `LIST`.

### 1.2 `fmt ` chunk for format tag 0x0270

FFmpeg requires exactly 14 codec-specific bytes for ATRAC3-in-WAV, so the payload is 32 bytes [FF]. Offsets are relative to the start of the payload. In a file with the usual chunk order (RIFF header, then `fmt `), the payload starts at file offset 0x14.

| Off | Size | Field | Meaning / value | Source |
|---|---|---|---|---|
| 0 | u16 | format tag | 0x0270 = ATRAC3 | [FF][MMW] |
| 2 | u16 | channels | 1 or 2. Joint stereo needs an even count. | [FF] |
| 4 | u32 | sample rate | 44100 in every listed flavour. The decoder itself is rate-agnostic. | [MMW][FF] |
| 8 | u32 | average bytes per second | Informational. Expected ≈ block_align × rate / 1024. The exact rounding used by Sony's encoder is UNKNOWN. Do not depend on it. | [FF reads but does not use] |
| 12 | u16 | block align | Bytes per frame, all channels together: 192, 304 or 384 for stereo (§2) | [FF][MMW] |
| 14 | u16 | bits per sample | Read but unused for ATRAC3. Typical value UNKNOWN. | [FF] |
| 16 | u16 | extra size (cbSize) | 14 | [FF] |
| 18 | u16 | extra +0 | "Unknown, always 1" | [FF] |
| 20 | u32 | extra +2 | Samples per channel; skipped by the decoder. Its exact meaning and typical value are UNKNOWN. Do not depend on it. | [FF] |
| 24 | u16 | extra +6 | **Coding mode.** 0 = independent channels; any non-zero value = joint stereo. | [FF] |
| 26 | u16 | extra +8 | Duplicate of the coding mode; ignored | [FF] |
| 28 | u16 | extra +10 | **Frame factor**, "always 1". It only scales the allowed block-align values (§2). Any other meaning is UNKNOWN. | [FF] |
| 30 | u16 | extra +12 | "Unknown, always 0" | [FF] |

**Validation done by FFmpeg [FF]:**
- 1 ≤ channels ≤ 8.
- Block align is one of 96·C·F, 152·C·F or 192·C·F, where C is the channel count and F is the frame factor.
- Block align ≤ 4096.
- Joint stereo needs an even channel count.

**Constants FFmpeg assumes for WAV [FF].** It does not read these from the file. They are listed so the implementer is not surprised by them in other containers:
- version 4
- samples per frame = 1024 × channels
- "delay" = 0x88E (2190)

### 1.3 `fact` chunk

- **Payload size 8** (the at3tool norm for ATRAC3 [D9]):

  | Off | Size | Field |
  |---|---|---|
  | 0 | u32 | total sample count (per channel) |
  | 4 | u32 | **skip samples**: encoder delay, usually 0x400 to 0x800 (1024 to 2048) [HCS] |

- **Payload size 12** (seen with 48 kHz ATRAC3plus [D9]): offset 0 is the total sample count, offset 4 is UNKNOWN, and offset 8 holds the skip samples. The rule is that skip samples is "the last value in the fact chunk" [HCS].
- FFmpeg reads only the first u32, as a sample count, and applies no skip [FF].
- **UNKNOWN:** whether the total sample count includes the skip samples or counts only playable samples after the skip. Determine this by tracing the game: compare the `fact` values with what GetSoundSample / DecodeData report.

### 1.4 `smpl` chunk (loop points)

This is the standard RIFF sampler chunk [RIFF]. All fields are u32.

**Header, 36 bytes:**

| Off | Field |
|---|---|
| 0 | manufacturer |
| 4 | product |
| 8 | sample period in ns |
| 12 | MIDI unity note |
| 16 | MIDI pitch fraction |
| 20 | SMPTE format |
| 24 | SMPTE offset |
| 28 | **number of loop records N** |
| 32 | sampler-specific data size |

**Then N loop records, 24 bytes each, at payload offset 36 + 24·k:**

| Off | Field |
|---|---|
| 0 | cue identifier |
| 4 | loop type: 0 = forward, 1 = alternating, 2 = backward |
| 8 | **loop start**, in samples |
| 12 | **loop end**, in samples, **inclusive**: "this sample will also be played" |
| 16 | fraction |
| 20 | play count: 0 means infinite in the RIFF convention |

The sampler-specific data, if any, follows the loop records.

**PSP specifics:**
- In AT3 RIFF headers, loop start and end are **absolute**. They count from the first decoded sample, *including* the skip samples. Example given by [HCS]: skip samples = 0x400 and loop start = 0x400 means "loop to the very beginning of the audible track".
- **UNKNOWN:**
  - whether the PSP honours more than the first loop record, the loop type, or the play count
  - whether SetLoopNum overrides the play count
  - Determine all three by tracing. Patapon sets the loop count explicitly via the API.

### 1.5 `data` chunk

- The payload is a plain concatenation of fixed-size frames, each *block align* bytes long. There are no per-frame headers and no padding [FF].
- Frame *k* starts at file offset D + k·BA, where D is the offset of the `data` payload and BA is the block align.
- FFmpeg truncates the payload size down to a whole number of frames [FF]. A trailing partial frame is not decoded.
- **RIFF AT3 is not scrambled.** FFmpeg turns descrambling off for WAV extradata [FF]. The XOR scrambling in §3.1 applies only to RealMedia.

---

## 2. Frame layout

| Flavour | Mode | Block align (stereo) | Bytes per channel unit | Bitrate at 44.1 kHz [CALC: BA·8·44100/1024] |
|---|---|---|---|---|
| 66 kbps (LP4) | joint stereo | 192 | (shared, see below) | 66 150 |
| 105 kbps | independent | 304 | 152 | 104 737.5 |
| 132 kbps (LP2) | independent | 384 | 192 | 132 300 |

Sources: [MMW] for the frame sizes, modes and bitrates; [WP] for LP2 = 132 kbps and LP4 = 66 kbps with joint stereo; [FF] for the 96/152/192-per-channel rule.

**Frame contents:**
- **Samples per frame:** 1024 per channel. Every frame decodes to exactly 1024 output samples per channel [FF][MMW].
- **Independent channels** (coding mode 0): the frame is split into C equal parts of BA / C bytes. Part *c* holds the sound unit of channel *c*: left first, then right [FF]. Each part is read by its own bit reader, which starts at the part's first byte. Unused trailing bits in a part are ignored.
- **Joint stereo** (coding mode non-zero): the whole frame of BA bytes holds one channel pair.
  - The first sound unit is read forwards from byte 0.
  - The second sound unit is read from the same BA bytes taken in **reverse byte order**, so the frame's last byte becomes the first byte read.
  - Details are in §3.11 [FF].

**Encoder delay / first-frame skip:**
- The container states it in `fact` (§1.3) [HCS].
- FFmpeg ignores it and outputs every decoded sample, starting with frame 0 [FF].
- Recommended timeline:
  - Decoded sample index s = 1024·k + i, for frame k and offset i, counted from the first frame in `data`.
  - That is the "absolute" coordinate that `smpl` uses [HCS].
  - The audible track starts at s = skip.
- Whether sceAtrac discards the first *skip* samples before handing data to the game is UNKNOWN (see §4).

---

## 3. The decode

### 3.0 Overview per frame

Steps (2) to (4) run once per channel, using state that persists between frames for that channel. Step (6) uses the channel-pair state.

1. **Descramble.** RealMedia only, not AT3.
2. **Parse the sound unit:** header, gain-control data, tonal components, then the spectrum. Then build the 1024-line spectrum: inverse-quantised subband coefficients plus the tonal components.
3. **Inverse MDCT per band.** The spectrum is four bands of 256 lines. Odd bands are first reversed in frequency. Each band goes through a 512-point inverse MDCT, then the synthesis window.
4. **Gain compensation and overlap-add per band.** This produces 4 × 256 time-domain band samples.
5. **Channel output.** Each channel now holds four sub-band signals of 256 samples, at 1/4 of the sample rate.
6. **Joint stereo only:** inverse matrixing, then channel weighting, both applied to those sub-band signals.
7. **QMF synthesis.** Three two-band QMF synthesis stages combine the four sub-band signals into 1024 output samples.
8. **Scale and round to s16.**

Overall structure: [MMW][WP]. Exact ordering: [FF].

### 3.1 Scrambling (RealMedia only)

For RealMedia ATRAC3:
- XOR each aligned 32-bit word of the frame with the constant 0x537F6103.
- The constant is applied in big-endian byte order, so the bytes 53 7F 61 03 are XORed onto frame bytes 0, 1, 2, 3, and the pattern repeats [MMW-RA][FF].

**RIFF AT3 does not use this** [FF]. No other obfuscation exists in RIFF AT3.

### 3.2 Persistent decoder state

**Per channel:**
- the overlap buffer: 1024 values, 256 per band, initially 0
- the gain-control data decoded in the *previous* frame: 4 bands, initially "no points"
- the three QMF history buffers: 46 values each, initially 0

**Per joint-stereo channel pair:**
- three generations of matrix selectors, 4 per generation (*older*, *old*, *newest*), all initially 3
- three generations of weighting parameters, each a (flag, index) pair, initially (0, 7) for all three

[FF]

### 3.3 Sound-unit header

- **Independent channels, and the first unit of a joint-stereo pair:** u6 sync, which must equal 0x28. Anything else is a frame error [FF][MMW].
- **Second unit of a joint-stereo pair:** u2, which must equal 3 [FF]. This 2-bit header comes *after* the stereo side information (§3.11).
- **Then u2 "coded QMF bands" b:** bands 0..b carry gain data; b + 1 bands in all [FF][MMW].

### 3.4 Gain-control data

For each band g = 0..b:
- u3 point count n_g (0..7).
- Then n_g pairs of: u4 **level code** c, then u5 **location code** ℓ.
- Location codes must be strictly increasing within a band. Otherwise it is a frame error.

Bands b+1..3 have no points [FF][MMW].

The data decoded in frame *t* is used twice (§3.9):
- its first level code scales the new IMDCT half in frame *t*
- its whole envelope shapes the output of frame *t+1*

### 3.5 Tonal components

The tonal section is:
1. u5 **group count** G. If G = 0, this section ends here.
2. u2 **mode selector** m:
   - m = 2 is a frame error
   - m = 0 means every group is VLC-coded
   - m = 1 means every group is CLC-coded
   - m = 3 means each group carries its own 1-bit mode
3. For each group in turn:
   1. b+1 one-bit **band flags**, for bands 0..b.
   2. u3 **length code** v; each component has v+1 coefficients.
   3. u3 **quantiser selector** q. A value of 0 or 1 is a frame error, so q is 2..7.
   4. If m = 3: a u1 mode bit for this group (0 = VLC, 1 = CLC). Otherwise the mode is m's low bit.
   5. Then, for each 64-line block β = 0 .. 4(b+1)−1 in increasing order, if the flag of band ⌊β/4⌋ is set:
      - u3 component count K. Then K times:
        1. u6 scale-factor index σ.
        2. u6 offset o. The component starts at spectral line p = 64β + o.
        3. Coefficient count L = min(v+1, 1024 − p).
        4. L mantissas, coded with selector q in the group's mode (§3.7).
        5. Coefficient j = mantissa_j × SF(σ) × R(q), for j = 0..L−1 (§3.8).

   Blocks whose band flag is clear carry nothing.

Limits: at most 64 components per unit in total; one more is a frame error.

Sources: [FF][MMW] (the field list matches [MMW]).

After the spectrum (§3.6) is built, each component's coefficients are **added** to spectral lines p .. p+L−1 [FF][MMW].

Let **T** be the largest exclusive end (p + L) over all components, or "none" if there are none. T is used in §3.10.

### 3.6 Spectral (subband) coefficients

1. u5 **last coded subband** N. Subbands 0..N, which is N+1 subbands, are present [FF].
   - Note: [MMW]'s prose says "0 indicates no coded subbands". FFmpeg always reads at least one subband entry. Follow FFmpeg.
2. u1 **coding mode** for all subbands: 0 = VLC, 1 = CLC.
3. N+1 × u3 **selectors** s_j, for j = 0..N. 0 means the subband is not coded and stays zero.
4. For each j with s_j ≠ 0, in order: u6 **scale-factor index** σ_j.
5. For each j = 0..N with s_j ≠ 0, in order: the mantissas of subband j. That is W_j = E[j+1] − E[j] values (table T4), coded per §3.7 with selector s_j.
6. Line E[j] + i = mantissa_i × SF(σ_j) × R(s_j).

All lines from E[N+1] to 1023 are zero. Lines in uncoded subbands are zero [FF][MMW].

Then the tonal coefficients are added (§3.5).

### 3.7 Mantissa coding

**Selector 1** (pairs). The value count is halved: W/2 codes, each giving two consecutive coefficients [FF].
- VLC: one Huffman code from book 1 (T1) gives a symbol 0..8, which maps to a pair (T10).
- CLC: u4. The upper two bits give the first coefficient and the lower two bits the second. Each 2-bit field maps 0 → 0, 1 → 1, 2 → −2, 3 → −1.
- Selector 1 never occurs in tonal groups, because q ≥ 2 there.

**Selectors 2..7** (single values).
- VLC: one code from book s (T1) gives a signed value.
- CLC: s*n* two's-complement, with n = 3, 3, 4, 4, 5, 6 for s = 2..7 (table T3) [FF].

**Huffman books.** Book s (s = 1..7) has 9, 5, 7, 9, 15, 31 and 63 entries. Codes are canonical:
- Order the entries as listed in T1.
- Give the first entry the all-zero code of its length.
- Each following code is the previous code plus one, shifted left by the increase in length.

All seven books are complete prefix codes. The resulting code values match the code lists published on [MMW] exactly [CALC]. Value order within each book, from shortest code up [FF]:

| Book | Values in code order |
|---|---|
| 2 | 0, +1, −1, +2, −2 |
| 3 | 0, ±1, ±2, ±3 (positive before negative) |
| 4 | 0, ±1, ±2, ±3, ±4 |
| 5 | 0, ±1, ±2, ±3, **±7**, ±4, ±5, ±6 |
| 6 | 0, ±1, ±2, ±3, **±15**, ±4 … ±14 |
| 7 | 0, **±31**, ±1 … ±30 |

In each book the extreme value gets a short code. Lengths are in T1.

**Worked examples [CALC]:**
- Book 1, VLC, bits `0` `100` `11111`: pairs (0,0), (0,+1), (−1,−1).
- Selector 1, CLC, bits `0110`: pair (+1, −2).
- Book 7, VLC, bits `000` `0010` `0011` `11111111` `11111110`: values 0, +31, −31, −30, +30.

### 3.8 Inverse quantisation

- **Scale factor:** SF(σ) = 2^((σ − 15)/3), σ = 0..63.
  - SF(0) = 0.03125, SF(15) = 1, SF(63) = 65536 (full table T2).
- **Reciprocal step:** R(s) = 1/1.5, 1/2.5, 1/3.5, 1/4.5, 1/7.5, 1/15.5, 1/31.5 for s = 1..7 (T3) [FF].
- **Coefficient:** mantissa × SF × R. These values are in **s16 units** under the IMDCT normalisation of §3.9, so the final output needs no further scale except rounding (§3.14) [CALC from FF's scale chain].

**Worked example: a complete small sound unit [CALC].** The 67-bit unit below decodes as follows.

```
101000 00 | 001 0101 00011 | 00000 | 00001 1 | 010 000 | 001111 | 001 111 010 110 000 000 011 101
```

| Bits | Field | Decoded |
|---|---|---|
| `101000` | sync | 0x28 ✓ |
| `00` | coded bands | b = 0 |
| `001 0101 00011` | band-0 gain | one point: level 5, location 3 |
| `00000` | tonal | none |
| `00001` | last coded subband | N = 1, so two subband entries |
| `1` | coding mode | CLC |
| `010 000` | selectors | s_0 = 2, s_1 = 0 (subband 1 not coded) |
| `001111` | scale factor | σ_0 = 15, so SF = 1 |
| eight s3 fields | mantissas | +1, −1, +2, −2, 0, 0, +3, −3 |

Multiplying by SF × R(2) = 0.4 gives lines 0..7 = 0.4, −0.4, 0.8, −0.8, 0, 0, 1.2, −1.2. Every other line is 0.

**Tonal worked example [CALC]** (b = 0):

```
00001 01 | 1 | 011 010 | 001 | 010010 000101 | 001 111 011 000 | 000 000 000
```

| Bits | Field | Decoded |
|---|---|---|
| `00001` | group count | G = 1 |
| `01` | mode selector | m = 1, all CLC |
| `1` | band flags | band 0 flagged |
| `011` | length code | v = 3, so 4 coefficients |
| `010` | quantiser selector | q = 2 |
| `001` | block 0 | one component |
| `010010` | scale factor | σ = 18, SF = 2 |
| `000101` | offset | 5, so p = 5 |
| `001 111 011 000` | mantissas | +1, −1, +3, 0 |
| `000 000 000` | blocks 1..3 | no components |

Coefficients: 2 × 0.4 × (+1, −1, +3, 0) = 0.8, −0.8, 2.4, 0, added to lines 5..8. T = 9. Total 50 bits.

### 3.9 Inverse MDCT, window, gain compensation and overlap

Split the 1024-line spectrum into four bands: band k holds lines 256k .. 256k+255.

**Odd-band reversal.** For bands 1 and 3, reverse the 256 lines before the transform: line i swaps with line 255 − i [FF]. This follows from the spectral inversion of the QMF high branch.

**IMDCT.** N = 256 coefficients X[0..255] give 512 samples. For n = 0..511:

  y[n] = − Σ_{k=0}^{255} X[k] · cos( (π/256) · (n + ½ + 128) · (k + ½) )

Notes:
- The leading minus sign and unit scale are deliberate. With them, the output lands directly in s16 units, matching FFmpeg's float output × 32768 [CALC: derived from FF's transform definition and its 1/32768 scale, and checked numerically against FF's documented half-length-plus-mirror construction to 2e-12].
- Any fast algorithm is acceptable if it reproduces this formula.

Check values for X[0] = 1, all other lines 0 [CALC]:
- y[0..3] = −0.704934080, −0.700568794, −0.696177131, −0.691759258
- y[254..257] = 0.700568794, 0.704934080, 0.709272826, 0.713584869
- y[508..511] = 0.722128194, 0.717870045, 0.713584869, 0.709272826

Check values for X[5] = 1 [CALC]:
- y[0..3] = 0.730562769, 0.774953107, 0.815814411, 0.852960605
- y[508..511] = −0.521975293, −0.578313796, −0.632018736, −0.682845546

**Window.** Multiply y[n] by W[n]. W is the decoding window: for n = 0..255, let

  a(n) = 1 + sin( π·((n + ½)/256 − ½) ),  W[n] = a(n) / ( ½·(a(n)² + a(255−n)²) ),  W[511 − n] = W[n].

This equals [MMW]'s formula wd = we / (we[n]² + we[255−n]²) with the encoder window we = a/2 [MMW][FF].
- Identity check: ½a(n)·W[n] + ½a(255−n)·W[255−n] = 1 for all n, to within 2e-16 [CALC].
- W[0..3] = 0.000009413, 0.000084723, 0.000235402, 0.000461562
- W[124..131] = 0.955300461 … 1.041018937
- W[252..259] = 1.000461136, 1.000235291, 1.000084709, 1.000009412, 1.000009412, 1.000084709, 1.000235291, 1.000461136
- Full table in T6.

**Bands skipped by the band count rule.** Bands above the band count B of §3.10 are not transformed. Use z[n] = 0 for all 512 samples.

**Gain compensation and overlap, per band k.** Let z[0..511] be the windowed IMDCT output and P[0..255] this band's overlap buffer, which is the second half of the previous frame's z. Let:
- **Gᵖ** = this band's gain points decoded in the *previous* frame (§3.4)
- **Gⁿ** = this band's gain points decoded in the *current* frame

Steps:
1. **Scale for the new half.** S = 2^(4 − c₀) if Gⁿ has at least one point, where c₀ is its first level code. Otherwise S = 1.
2. **Envelope g[0..255] from Gᵖ.** With no points, g ≡ 1. Otherwise, with points (c_i, ℓ_i) for i = 0..n−1, let e_i = 8ℓ_i, and let c_n = 4 stand for the level after the last point. Walking a sample position upward from 0, for each point i in turn:
   - (a) every sample before e_i gets 2^(4 − c_i)
   - (b) the 8 samples e_i .. e_i+7 get 2^(4 − c_i) · r^j for j = 0..7, where r = 2^(−(c_{i+1} − c_i)/8). This ramps geometrically toward the next level.

   All samples from e_{n−1} + 8 onward get 1.

   Strictly increasing locations guarantee that the ramps do not overlap [FF]. Constants: level multiplier 2^(4−c) and ramp ratio 2^(−d/8) are in T7. A location step is 8 samples, and the largest location, 31, ends at 256.
3. **Output.** out[n] = ( S·z[n] + P[n] ) · g[n] for n = 0..255. This is band k's 256 time-domain samples for this frame.
4. **Save.** P[n] ← z[256 + n]: the *unscaled* second half, without S or g.
5. **Rotate state.** After all four bands are done, Gⁿ becomes the next frame's Gᵖ.

Sources for steps 1 to 5: [FF]. [MMW] says this is the same tool as the MPEG-AAC SSR gain control.

**Gain-envelope worked example [CALC].** Points (level 2, location 3) and (level 5, location 10):
- g[0..23] = 4.
- g[24..32] = 4.000000, 3.084422, 2.378414, 1.834008, 1.414214, 1.090508, 0.840896, 0.648420, 0.500000.
- So the first ramp is g[24..31] = 4.000000 … 0.648420.
- g[32..79] = 0.5.
- The second ramp is g[80..87] = 0.500000, 0.545254, 0.594604, 0.648420, 0.707107, 0.771105, 0.840896, 0.917004.
- g = 1 from index 88 onward.

### 3.10 Which bands are transformed (FFmpeg rule; flagged)

FFmpeg computes a band count B and transforms only bands 0..B. Bands above B get z ≡ 0, but the overlap-add and the buffer save of §3.9 still happen [FF]:
- B = ⌊(E[N] − 1) / 256⌋, using floor division, so N = 0 gives B = −1.
- If there are tonal components: B = max(B, ⌊(T + 256)/256⌋).

**Caution: possible data loss.** The rule uses E[N], the *start* of the last coded subband, not its end. If the last coded subband is the first one of a band (N = 18, 26, 29 or 31, starting at lines 256, 512, 704 or 896), FFmpeg does not transform it, and its non-zero coefficients are silently dropped. N = 0 drops subband 0 entirely.
- FFmpeg labels this a work-around for "broken specification/files".
- **UNKNOWN** whether the PSP decoder behaves the same way.
- Transforming all four bands always is mathematically harmless for bands that really are zero.
- Recommendation: implement both behind a switch. Default to FFmpeg's rule when comparing against FFmpeg output.

### 3.11 Joint-stereo framing and side information

For a channel pair occupying the whole frame (BA bytes) [FF]:

1. **First unit.** Read it from byte 0 forwards: 6-bit sync 0x28, then the rest of §3.3–3.8 as usual. The bit reader is bounded by BA bytes.
2. **Reverse the frame.** Form a copy of the BA bytes in reverse order.
3. **Skip fill bytes.** Skip every leading byte equal to 0xF8 in the reversed copy. If the run reaches about BA − 4 bytes, it is a frame error.
4. **Side information.** From the first non-0xF8 byte, MSB-first, read:
   - u1 weighting flag φ and u3 weighting index ω
   - 4 × u2 matrix selectors, for sub-bands 0, 1, 2 and 3 in that order
5. **Second unit.** Then read the second sound unit, with a 2-bit header that must equal 3.

**State updates on receipt, each frame:**
- **Weighting generations:** older ← old, old ← newest, newest ← (φ, ω).
- **Matrix generations:** for each of the 4 sub-bands, older ← old, old ← newest, newest ← the new selector.
- These rotations happen as the side information is read, before unit 2 is decoded and before §3.12–3.13 run.

Both units are fully decoded through §3.9, giving two sets of four 256-sample sub-band signals: A_k for the first unit and B_k for the second. §3.12 then combines them. Note that the side information read in frame t takes effect with a delay:
- matrixing uses the *older* and *old* generations
- weighting uses the *older* and *old* weighting generations

These generations are taken after this frame's rotation. A value read in frame t is therefore "newest" during frame t and unused. In frame t+1 it becomes the transition target, "old", and in frame t+2 it becomes the transition start, "older". The delay is one frame [FF].

### 3.12 Inverse matrixing (joint stereo)

The matrix coefficient pair for a selector σ is (λ_σ, ρ_σ): σ0 = (0, 2), σ1 = (2, 2), σ2 = (0, 0), σ3 = (1, 1) (T8) [FF].

For each sub-band k = 0..3, with p = older selector, c = old selector, and the samples a = A_k[n] and b = B_k[n]:

**Transition** (only when p ≠ c), for n = 0..7, using linear interpolation I(u, v, n) = u + (n/8)(v − u):

- first = a·I(λ_p, λ_c, n) + b·I(ρ_p, ρ_c, n)
- second = 2a − first

**Steady state**, for the remaining samples of the 256 (n = 8..255 after a transition, otherwise n = 0..255):

| c | first channel | second channel |
|---|---|---|
| 0 | 2b | 2(a − b) |
| 1 | 2(a + b) | −2b |
| 2 or 3 | a + b | a − b |

Note: for selector 2, the transition coefficients (0, 0) are *not* consistent with the steady-state rule (a+b, a−b), unlike selectors 0, 1 and 3. This is reproduced from FFmpeg as-is [FF]. **UNKNOWN** whether the original decoder agrees. In practice selector 2 is probably rare.

**Worked example [CALC]:** a = 1, b = 0.5.
- Steady c = 0 gives (1, 1). c = 1 gives (3, −1). c = 3 gives (1.5, 0.5).
- Transition from p = 3 to c = 0 at n = 4: I(1, 0, 4) = 0.5 and I(1, 2, 4) = 1.5, so first = 0.5 + 0.75 = 1.25 and second = 2 − 1.25 = 0.75.

### 3.13 Channel weighting (joint stereo)

**Weight pair from (flag, index):**
- index 7 gives (1, 1).
- Otherwise u = index/7 and v = √(2 − u²), giving (u, v) if flag = 0 or (v, u) if flag = 1.
- Table T9.

Let (w₀ᴬ, w₀ᴮ) = pair(older generation) and (w₁ᴬ, w₁ᴮ) = pair(old generation).

- **When to apply:** only if at least one of the two generations has index ≠ 7.
- **Where:** only to sub-bands 1, 2 and 3. **Sub-band 0 is never weighted.**
- **How, for each of those sub-bands:**
  - For n = 0..7: first channel × I(w₀ᴬ, w₀ᴮ, n), and second channel × I(w₁ᴬ, w₁ᴮ, n).
  - For n = 8..255: first channel × w₁ᴬ, and second channel × w₁ᴮ.

[FF]

**Flag: likely defective.** As written, FFmpeg's transition ramps go between the two members of one *generation*, not from the older to the old value of the *same channel*. The jump at n = 8 shows this. The evident intent is first × I(w₀ᴬ, w₁ᴬ, n) and second × I(w₀ᴮ, w₁ᴮ, n).
- **UNKNOWN** which one Sony's decoder uses.
- The difference is confined to 8 samples per sub-band per frame at sub-band rate.
- Use FFmpeg's form to match FFmpeg test vectors.

Weighting runs after matrixing, before QMF [FF].

### 3.14 QMF synthesis

**Prototype.** 48 taps h[0..47], symmetric with h[i] = h[47−i] = 2·q[i]. The 24 published half-values q are listed in T5 [MMW][FF].
- Checks: Σh = 1.999890932; the even-index and odd-index tap sums are each 0.999945466.

**Two-band synthesis stage** (inputs L[0..m−1] and H[0..m−1], output O[0..2m−1], history Z of 46 values):

1. **Build the extended sequence.** u = Z[0..45] followed by the interleaved sums and differences L[0]+H[0], L[0]−H[0], L[1]+H[1], L[1]−H[1], … So u has 46 + 2m entries.
2. **Filter.** For j = 0..m−1:
   - O[2j] = Σ_{i odd, 1..47} u[2j + i]·h[i]
   - O[2j+1] = Σ_{i even, 0..46} u[2j + i]·h[i]

   Note the even/odd swap: the odd-tap sum comes first.
3. **New history.** Z ← u[2m .. 2m+45], the last 46 entries.

[FF]

**Three-stage tree per channel.** Each stage has its own persistent history Z, so each channel holds three histories. With the four sub-band signals S0..S3 (256 samples each, after §3.9, or after §3.12–3.13 for joint stereo) [FF]:

| Stage | Low input L | High input H | m | Output |
|---|---|---|---|---|
| α | S0 | S1 | 256 | 512 samples, X |
| β | **S3** | **S2** | 256 | 512 samples, Y. The low/high order is swapped. |
| γ | X | Y | 512 | the final 1024 samples |

**Checks [CALC]:**
- **Unit impulse:** S0[0] = 1 in the first frame, everything else 0, all histories zero.
  - Output is non-zero for indices 0..141 (142 samples).
  - out[0..3] = 8.54868831e-10, 5.38302168e-09, 8.6669074e-09, 1.62848789e-08.
  - The peak is at index 70, value 1.013535708.
- **DC:** S0 ≡ 1 held for three frames, S1 = S2 = S3 = 0, gives a steady output of 0.999890935.

### 3.15 Output to s16

The pipeline above is already in s16 units (§3.8 and §3.9). For each sample: s16 = clamp( round-to-nearest(value), −32768, 32767 ) [CALC from FF's float output × 32768].

Interleave the channels as L, R, L, R … for stereo. Bit-exactness against FFmpeg is not expected, because FFmpeg uses float arithmetic and its own FFT ordering. Agreement within ±1 or 2 LSB on normal material is a reasonable test target.

### 3.16 Errors

FFmpeg treats the following as a failed frame and produces no output for that frame [FF]:
- a bad sync value (0x28 or 3)
- tonal mode selector 2
- a tonal quantiser selector ≤ 1
- more than 64 tonal components
- non-increasing gain locations
- a fill-byte run that is too long

What the PSP does on a corrupt frame is **UNKNOWN**. Suggestion: output 1024 samples of silence and keep the state.

---

## 4. PSP sceAtrac behaviour (public documentation only)

**What the public documentation states** [PSPSDK]:
- **sceAtracSetDataAndGetID(buf, size):** creates an ID from a buffer "holding the atrac3 data, including the RIFF/WAVE header". It returns the ID, or a negative value on error.
- **sceAtracDecodeData(id, out, outN, outEnd, outRemainFrame):** "Decode a frame of data."
  - outN receives the number of samples in the decoded frame.
  - outEnd receives a boolean: "indicating if the decoded frame is the last one".
  - outRemainFrame receives **−1 if all the data is already in memory**, otherwise the number of remaining undecoded frames in memory.
  - It returns a negative value on error, otherwise 0. The output buffer is typed as 16-bit samples.
- **sceAtracGetRemainFrame(id, out):** same semantics as outRemainFrame.
- **sceAtracGetStreamDataInfo(id, writePtr, availableBytes, readOffset):**
  - writePtr is "where to read the atrac data" *into*: the game copies file bytes there.
  - availableBytes is the number of bytes that may be written at writePtr.
  - readOffset is the file offset to seek to before reading.
- **sceAtracAddStreamData(id, bytesToAdd):** tells the library that bytesToAdd bytes were written at the location GetStreamDataInfo gave.
- **sceAtracGetBitrate:** the bitrate in kbps.
- **sceAtracSetLoopNum(id, n):** "Sets the number of loops".
- **sceAtracGetNextSample:** the number of samples in the *next* frame to be decoded. This implies frames can report fewer than 1024 samples, presumably at the skip boundary, at the end, and at loop points; the exact rule is UNKNOWN.
- **sceAtracGetMaxSample:** "the maximum number of samples of the atrac3 stream". Whether this is per frame or per stream is ambiguous in the text; UNKNOWN.
- **sceAtracReleaseAtracID.**

**Derived from the container and codec, without PSP evidence** [CALC]:
- Frame k of the file lives at file offset D + k·BA (§1.5).
- Absolute sample s lies in frame ⌊s/1024⌋ at offset s mod 1024 (§2).
- A `smpl` loop [Ls, Le], with Le inclusive (§1.4), spans frames ⌊Ls/1024⌋ to ⌊Le/1024⌋.
- Decoding a frame correctly needs the previous frame's overlap and gain state and the QMF histories. In joint stereo it also needs the side information of the two previous frames.
  - So a decoder that jumps to the loop-start frame must either pre-roll at least 2 earlier frames (3 is safe) or accept a transient.
  - Which of these the PSP does is UNKNOWN.

**UNKNOWN. Determine each of these by tracing the game (Patapon) on hardware or by HLE logging:**

1. **DecodeData at the end of data.** For the final frame (no loop), what are outN, outEnd and outRemainFrame?
   - Does outEnd go to 1 on the last frame containing samples, or on a following call?
   - What does a call after the end return: an error code and its value?
   - Is the last frame truncated to the `fact` total (outN < 1024)?
2. **DecodeData across a loop.**
   - Is outN for the frame containing Le cut at Le+1?
   - Does the next call start mid-frame at Ls, producing a short frame of 1024 − (Ls mod 1024) samples, or something else?
   - How are the loop counter, and outEnd once the loops are exhausted, reported?
   - What do −1 or 0 loops mean in SetLoopNum (infinite? no loop?)?
   - Does SetLoopNum fail when the file has no `smpl` chunk?
3. **Skip samples.** Are the first `fact`-skip samples dropped, so that the first DecodeData returns fewer than 1024 samples or starts later?
4. **sceAtracSetData (the variant that takes an existing ID) and partial initial buffers.** In Patapon, the whole file is in memory but only 0x2000 bytes are declared at first.
   - Which DecodeData values result, and in particular what outRemainFrame becomes while the file is only partly loaded?
   - How many frames can be decoded from the first 0x2000 bytes, after subtracting the header?
5. **GetStreamDataInfo arithmetic.** For a streaming (half-way or ring) buffer, how are writePtr, availableBytes and readOffset computed?
   - The documentation gives only the meanings above.
   - Unknowns:
     - the ring wrap rule
     - whether the buffer is split into halves
     - how readOffset jumps back to the loop-start frame when the loop end is reached
     - what is returned once all data has been delivered (availableBytes = 0? readOffset = file size?)
   - Record the triples (writePtr − buffer base, availableBytes, readOffset) and the AddStreamData arguments call by call.
6. **sceAtracGetNextDecodePosition and sceAtracGetSoundSample.** These are absent from the public PSPSDK documentation, so their semantics are UNKNOWN. That covers whether positions are absolute (including skip) or relative, and the units and order of end/loop-start/loop-end in GetSoundSample. Trace them.
7. **Where decoded frame boundaries sit relative to the data offset.** Codec-wise, frame k is bytes D + k·BA. Whether the library's sample counter starts at D, or at D shifted by the skip, is UNKNOWN; see items 3 and 6.
8. **Output layout.** Whether DecodeData writes interleaved s16 stereo (L, R), and what it writes for mono files (duplicated to stereo or not), is UNKNOWN. The PSPSDK only types the buffer as 16-bit.
9. **Error codes.** None of the negative return values are publicly documented.

---

## 5. Implementation checklist (summary of the required order of operations)

1. Parse RIFF and locate `fmt `, `fact`, `smpl` and `data`.
2. From `fmt `: channels, block align, joint-stereo flag (extra +6 ≠ 0), frame factor (extra +10).
3. For each frame of BA bytes:
   - Independent channels: decode C units from equal slices.
   - Joint stereo: decode unit 1 forwards; reverse the bytes; skip 0xF8; read the side information; decode unit 2 with its 2-bit header.
4. For each unit: header → gain (stored as "current") → tonal → spectrum → add tonal → band count B → for each band: reverse if odd → IMDCT (minus sign, unit scale) → window → gain/overlap using the previous gain and S from the current gain → save the second half → swap the gain generations.
5. Joint stereo: matrix with the (older, old) selectors, then weight sub-bands 1..3 with the (older, old) weights, then rotate the generations as the side information is read.
6. QMF tree α(S0,S1), β(S3,S2), γ(X,Y), each stage with its own history.
7. Round and clamp to s16, interleave, and apply skip/loop/end bookkeeping per the sceAtrac findings.
