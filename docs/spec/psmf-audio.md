# ATRAC3plus audio inside PSMF movies

## Provenance

* **Date:** 2026-10-13
* **Written for:** Kumquat (a PSP emulator in Rust), spec author of the two-session split approved on 2026-10-13.
* **Statement:** Prose specification written from behavioural reading; contains no source code.
* **Sources:**
  * FFmpeg n7.1, commit b08d7969c550a804a59511c7b83f2dd8cc0499b8 (LGPL-2.1): libavformat/mpeg.c and mpeg.h, read for
    generic MPEG program-stream and PES behaviour. That release has no PSMF-specific handling.
  * multimedia.cx wiki, "PSMF" (rev. 12125, 2010).
  * FFmpeg-devel mailing list, used as prose only:
    * 2014-11 thread "[DISCUSSION] Atrac3+ streams inside PSMF"
    * 2017-12-22 M. Poliakovski, "mpeg: add experimental support for PSMF audio" (with its ATRAC3+ parser)
    * 2018-01-05 M. De Meo, the reposted series
    * 2006-06 "pmf demuxing/decoding"
  * VLC commit "demux: ps: handle PSP PSMF" (2017-03), read as a prose description.
  * ISO/IEC 13818-1 (MPEG-2 Systems), for general PES and pack-header facts that are common knowledge.
* **Not consulted:** No PSP emulator source and no Sony SDK material.
* **Python checks:** Worked numbers were computed with my own Python (`python -I`).
* **Companion:** `atrac3plus.md`. §2.3 there defines the config word used below.

Source tags:

| Tag | Source |
|---|---|
| [FF] | FFmpeg n7.1 behaviour |
| [MW] | multimedia.cx wiki |
| [ML] | FFmpeg-devel prose |
| [VLC] | VLC commit description |
| [ISO] | MPEG-2 Systems |
| [CALC] | My own computation |
| UNKNOWN | Determine by tracing the game |

---

## 1. PSMF file header

The header is big-endian and is followed by MPEG-2 program-stream data. [MW]

| Off | Size | Field | Notes |
|---:|---:|---|---|
| 0x00 | 4 | magic | ASCII "PSMF" [MW][VLC] |
| 0x04 | 4 | version | 4 ASCII digits; VLC checks that every byte has the 0x30 pattern [MW][VLC]. "PSMF00…" is the detection signature used by the 2018 FFmpeg patch [ML] |
| 0x08 | 4 | data offset | where the program stream starts, relative to the file start. Seemingly always 0x800 [MW]; 2048 and sometimes 4096 [ML 2006]. VLC reads the low 16 bits at 0x0A [VLC] |
| 0x0C | 4 | data size | bytes of program stream after the data offset [MW] |
| 0x10 | 0x40 | zero padding | [MW] |
| 0x50 | 4 | mapping-table size | counted from 0x54 [MW] |
| 0x54 | 2 | unknown, 0? | [MW] |
| 0x56 | 4 | tick frequency | VLC uses it as the divisor for duration [VLC][MW] |
| 0x5A | 2 | unknown, 0? | [MW] |
| 0x5C | 4 | duration | in ticks; seconds = duration / tick frequency [MW][VLC] |
| 0x60 | 4 | mux rate | equals program_mux_rate in the pack headers [MW][VLC] |

* The per-stream description table is UNKNOWN from permitted sources: its location after 0x64, entry size, stream
  id, private sub-id, channel count and rate fields.
* **Recommendation:** do not rely on that table to find the audio. Find the audio from the PES packets themselves
  (§3). Read channels, rate and frame size from each audio unit's own header (§4). Tracing a real file will show
  whether the table also states them. Ridge Racer and Ratchet & Clank `.pmf` files are the reference material.

---

## 2. Program-stream packets (generic MPEG-2 Systems)

The data after the data offset is a normal MPEG-2 program stream. [MW][ISO][FF]

### 2.1 Pack header

* Start code 00 00 01 BA. [ISO][FF]
* The MPEG-2 form (top bits of the next byte = 01) is 14 bytes long. Its 14th byte's low 3 bits give a count of
  stuffing bytes that follow. [ISO]
* PSMF uses 2048-byte packs: each pack header plus its PES fills 2048 bytes. [ML 2014: "packets of the same size,
  usually 2048 bytes"]

### 2.2 System header

The system header has start code 00 00 01 BB and a 16-bit length. Skip it. [ISO][FF]

### 2.3 PES packets

* Video uses stream id 0xE0, with code 00 00 01 E0. [MW]
* Audio uses **private_stream_1**, with code 00 00 01 BD. [MW][ML]
* Padding (0xBE) and private_stream_2 (0xBF) packets may appear. Skip them by their length. [ISO]

A PES packet is laid out like this: [ISO][FF]
1. Start code, 4 bytes.
2. A 16-bit **PES_packet_length**, the number of bytes after this field.
3. In the MPEG-2 form (top bits 10 in the first of these bytes): one flags byte, then a second flags byte whose
   top two bits are PTS_DTS_flags (10 = PTS only, 11 = PTS and DTS), then **header_data_length** (H).
4. The next H bytes hold PTS (5 bytes), DTS (5 bytes) when present, then optional fields and stuffing.
5. The payload starts right after them. Payload length = PES_packet_length − 3 − H.

The PTS is 33 bits at 90 kHz, spread over 5 bytes as [0010 or 0011, PTS 32..30, 1], [PTS 29..22], [PTS 21..15, 1],
[PTS 14..7], [PTS 6..0, 1]. [ISO]

Example [CALC]: PTS = 90000 (one second) encodes as 21 00 05 BF 21.

---

## 3. The private_stream_1 payload in PSMF

1. **Byte 0, sub-stream id.** If its high nibble is 0, the packet carries ATRAC3plus. The low nibble 0..15 is the audio
   stream number. [ML] Movies normally have only stream 0. That is an expectation; verify.
2. **Byte 1.** One more byte, described as padding and skipped. Its value and meaning are UNKNOWN. [ML]
3. **Bytes 2 onward** are the audio elementary-stream bytes of §4. [ML]

Plain DVD-style handling reads only *one* sub-id byte, which is wrong for PSMF: PSMF needs two bytes stripped. [FF][ML]

Conflicting note: a disabled VLC code path would skip **14** bytes at the start of each payload. [VLC] That would equal
the 2 bytes above plus a 2-byte prefix plus the 8-byte unit header (§4), if a 2-byte prefix were present every time.
The VLC path is compiled out, and the FFmpeg patch describes a different scheme, so the exact preamble is UNKNOWN.
Verify by hex dump (§7).

---

## 4. Audio elementary stream: sound units

The audio bytes, concatenated across PES packets of the same sub-stream, form a sequence of **sound units**. Each unit
is an 8-byte header followed by exactly one ATRAC3plus frame. [ML]

| Byte | Content |
|---:|---|
| 0–1 | sync word 0x0F 0xD0 [ML] |
| 2–3 | config word, big-endian (`atrac3plus.md` §2.3): rate index, channel id, frame-size code [ML] |
| 4–7 | UNKNOWN. The reference parser reads past them without interpreting them [ML] |
| 8 … 8+F−1 | one ATRAC3plus frame of F = 8·k + 8 bytes [ML] |

* The parser rejects a header with a zero channel id, an invalid rate or a zero size. [ML]
* Implied bit rate: rate × F × 8 / 2048. [ML]
* **The decoder input is only the F frame bytes. Strip the 8-byte header.** [ML]
* One sound unit decodes to **2048 samples per channel** (`atrac3plus.md` §3.1). [FF]
* A unit lasts 2048/44100 s, which is 4179.59 ticks of the 90 kHz clock. [CALC]

### 4.1 Packet boundaries and split units

* Units are not aligned to PES packets. A 2048-byte pack normally carries several whole units, and a unit can straddle
  two packets. [ML 2014]
* The reference parser assumes this rule [ML]: at the start of each PES payload's audio bytes (after the 2 bytes of
  §3), look at the first 16-bit big-endian value.
  * If it is 0x0FD0, a new sound unit starts right there. Nothing is skipped.
  * Otherwise the value is a **byte count**. Remove those two bytes. The next *count* bytes complete the unit that was
    cut at the end of the previous packet. After them comes the next 0x0FD0 header.
* The 8-byte header itself can also be cut across packets. Buffer the partial header until it is complete. [ML]
* A count cannot be confused with the sync word, because counts are below the 2048-byte packet size. [CALC]

### 4.2 Expected parameters

* A disabled VLC path hard-codes 2 channels, 44100 Hz and frame size 376 for PSMF audio. [VLC] That would be config
  word 0x282E (rate 1, id 2, k = 46). [CALC]
* Treat this as a hint only. Always use each unit's own config word.

---

## 5. sceMpeg API level

* What **sceMpegGetAtracAu** returns, and how many frames make one AU, is UNKNOWN. It might be one sound unit, it might
  be header plus frame, and the PTS attached to it is also unknown. Nothing permitted documents it.
* What **sceMpegAtracDecode** produces is also UNKNOWN: the output sample format, whether mono is duplicated, the
  buffer size, and whether it expects the 8-byte header or skips it.
* A consistent model to start from, to confirm by tracing:
  * One AU is one sound unit, starting at a 0x0FD0 header, with the PTS of the PES packet in which that header starts.
  * One decode call consumes one AU and yields 2048 samples per channel as interleaved s16.
* **Determine by tracing:**
  * Log the AU buffer contents and size the game passes in. Does it start with 0F D0? Is it 8 + F bytes?
  * Log the output buffer size the game passes to the decode call. 2048 × 2 channels × 2 bytes = 8192 would mean
    stereo s16.
  * Log the PTS values the game reads, to see the per-AU timing step. 4180 is expected (§4).

---

## 6. Worked example: one PES payload [CALC]

Assume a PES payload of 2010 bytes after the PES header. It begins:

`00 FF  0F D0 28 2E xx xx xx xx  <376 frame bytes>  0F D0 28 2E …`

* Byte 0 = 00: sub-stream 0, ATRAC3plus.
* Byte 1: the skipped byte. Its value is UNKNOWN; FF is only a placeholder here.
* The audio bytes then start with 0F D0, so a unit starts here.
* Config 0x282E: 44100 Hz, stereo, F = 376.
* That unit occupies 8 + 376 = 384 bytes.
* 2008 audio bytes hold 5 whole units (1920 bytes) plus 88 bytes of a sixth. That is the full 8-byte header and the
  first 80 frame bytes.
* The next audio PES payload of stream 0 should then start with byte 0, byte 1 and the count 0x0128 (296 = 376 − 80),
  then those 296 bytes, then the next 0F D0.

The byte values in this example are illustrative. The 2-byte-count behaviour comes from [ML] and must be confirmed on
real files.

---

## 7. Verification recipe for the implementer (tracing the game)

1. Take a Ridge Racer or Ratchet & Clank `.pmf` file. Check the "PSMF" magic, the 4-digit version and the data offset
   (§1).
2. Find the first 00 00 01 BD after the data offset. Parse the PES header (§2.3) to the payload start.
3. Find the first 0F D0 in that payload. Note its offset from the payload start. 2 confirms §3. 4 would suggest a
   2-byte prefix that is always present, and a 14-byte skip total would back the VLC scheme.
4. Read the config word after 0F D0. Check that F = 8k + 8 and that the next 0F D0 sits exactly 8 + F bytes later.
5. Record bytes 4–7 of several headers to work out their meaning. Candidates: a running counter, or an
   all-constant field.
6. Check the start of a later audio PES for the 2-byte continuation count.
7. Match the in-game sceMpegGetAtracAu buffers against these units (§5).

---

## 8. UNKNOWN list (this file)

1. The PSMF stream-description table: its location, entry size and fields.
2. The meaning of the tick frequency at 0x56. A 90 kHz value is expected but not confirmed.
3. The value and meaning of the second byte of each private_stream_1 payload.
4. Whether a 2-byte continuation count is always present or only when a unit is split. This decides between the 2-byte
   ([ML]) and 14-byte ([VLC]) preambles.
5. Bytes 4–7 of the 8-byte sound-unit header.
6. The sceMpegGetAtracAu AU definition, its PTS assignment and the number of frames per AU.
7. The sceMpegAtracDecode input expectations (header kept or stripped) and its output format and size.
8. Whether PSMF movies ever carry more than one audio stream, or non-ATRAC audio such as LPCM (sub-id high nibble
   ≠ 0).
