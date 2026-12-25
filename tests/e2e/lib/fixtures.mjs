import fs from 'node:fs';
import path from 'node:path';
import zlib from 'node:zlib';

// Precomputed IEEE 802.3 CRC-32 table for PNG chunks.
const CRC32_TABLE = (() => {
  const table = new Uint32Array(256);
  for (let n = 0; n < 256; n += 1) {
    let c = n;
    for (let k = 0; k < 8; k += 1) {
      c = (c & 1) !== 0 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    }
    table[n] = c >>> 0;
  }
  return table;
})();

function crc32(buf) {
  let c = 0xffffffff;
  for (let i = 0; i < buf.length; i += 1) {
    c = CRC32_TABLE[(c ^ buf[i]) & 0xff] ^ (c >>> 8);
  }
  return (c ^ 0xffffffff) >>> 0;
}

function pngChunk(type, data) {
  const typeBuf = Buffer.from(type, 'ascii');
  const lenBuf = Buffer.alloc(4);
  lenBuf.writeUInt32BE(data.length, 0);
  const crcInput = Buffer.concat([typeBuf, data]);
  const crcBuf = Buffer.alloc(4);
  crcBuf.writeUInt32BE(crc32(crcInput), 0);
  return Buffer.concat([lenBuf, typeBuf, data, crcBuf]);
}

/**
 * Generates a valid 1x1 RGBA PNG image programmatically using zlib + IEEE CRC-32.
 */
export function makeMinimalPng([r = 255, g = 0, b = 0, a = 255] = []) {
  const signature = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);

  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(1, 0); // width = 1
  ihdr.writeUInt32BE(1, 4); // height = 1
  ihdr[8] = 8; // bit depth = 8
  ihdr[9] = 6; // color type = 6 (RGBA)
  ihdr[10] = 0; // compression = deflate
  ihdr[11] = 0; // filter = adaptive
  ihdr[12] = 0; // interlace = none

  // Single scanline: filter byte 0 + 4 RGBA bytes.
  const rawScanline = Buffer.from([0x00, r & 0xff, g & 0xff, b & 0xff, a & 0xff]);
  const compressed = zlib.deflateSync(rawScanline);

  return Buffer.concat([
    signature,
    pngChunk('IHDR', ihdr),
    pngChunk('IDAT', compressed),
    pngChunk('IEND', Buffer.alloc(0)),
  ]);
}

/**
 * Generates a valid baseline 1x1 grayscale JFIF JPEG.
 */
export function makeMinimalJpeg() {
  const soi = Buffer.from([0xff, 0xd8]);
  const app0 = Buffer.from([
    0xff, 0xe0, 0x00, 0x10,
    0x4a, 0x46, 0x49, 0x46, 0x00, // "JFIF\0"
    0x01, 0x01, // version 1.01
    0x00, // aspect ratio units
    0x00, 0x01, 0x00, 0x01, // 1x1
    0x00, 0x00, // no thumbnail
  ]);

  // Quantization table 0: 64 entries of 1
  const dqt = Buffer.concat([
    Buffer.from([0xff, 0xdb, 0x00, 0x43, 0x00]),
    Buffer.alloc(64, 1),
  ]);

  // Start of Frame (baseline DCT, 8-bit, 1x1, 1 component)
  const sof0 = Buffer.from([
    0xff, 0xc0, 0x00, 0x0b,
    0x08,
    0x00, 0x01, // height = 1
    0x00, 0x01, // width = 1
    0x01, // components = 1
    0x01, 0x11, 0x00, // id=1, sampling=1x1, quant=0
  ]);

  // Minimal Huffman DC table 0: 1 code of length 1 (symbol 0x00 -> code '0')
  const dhtDc = Buffer.from([
    0xff, 0xc4, 0x00, 0x14,
    0x00, // class 0 (DC), id 0
    0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, // symbol 0x00
  ]);

  // Minimal Huffman AC table 0: 1 code of length 1 (symbol 0x00 EOB -> code '0')
  const dhtAc = Buffer.from([
    0xff, 0xc4, 0x00, 0x14,
    0x10, // class 1 (AC), id 0
    0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, // symbol 0x00 (EOB)
  ]);

  const sos = Buffer.from([
    0xff, 0xda, 0x00, 0x08,
    0x01, // 1 component
    0x01, 0x00, // component 1, DC=0/AC=0
    0x00, 0x3f, 0x00, // Ss=0, Se=63, AhAl=0
  ]);

  // DC diff = 0 (bit 0), AC EOB = 0 (bit 0), padded with 1s -> 0b00111111 = 0x3f
  const scanData = Buffer.from([0x3f]);
  const eoi = Buffer.from([0xff, 0xd9]);

  return Buffer.concat([soi, app0, dqt, sof0, dhtDc, dhtAc, sos, scanData, eoi]);
}

/**
 * Generates a valid 1x1 GIF89a image.
 */
export function makeMinimalGif() {
  return Buffer.from([
    // Header: GIF89a
    0x47, 0x49, 0x46, 0x38, 0x39, 0x61,
    // Logical Screen Descriptor: 1x1, GCT flag=1, 2 colors
    0x01, 0x00, 0x01, 0x00, 0x80, 0x00, 0x00,
    // Global Color Table: color 0 = red, color 1 = black
    0xff, 0x00, 0x00, 0x00, 0x00, 0x00,
    // Image Descriptor: left=0, top=0, w=1, h=1, no local table
    0x2c, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00,
    // LZW min code size = 2; sub-block len = 2; codes [4(clear), 0(pixel), 5(eoi)] = 0x144 LE
    0x02, 0x02, 0x44, 0x01,
    // Block terminator + GIF trailer ';'
    0x00, 0x3b,
  ]);
}

/**
 * Generates a valid 1x1 lossless WebP (RIFF + WEBPVP8L).
 */
export function makeMinimalWebp() {
  const bytes = [];
  let currentByte = 0;
  let bitPos = 0;

  function writeBits(value, count) {
    for (let i = 0; i < count; i += 1) {
      if (((value >>> i) & 1) !== 0) {
        currentByte |= 1 << bitPos;
      }
      bitPos += 1;
      if (bitPos === 8) {
        bytes.push(currentByte);
        currentByte = 0;
        bitPos = 0;
      }
    }
  }

  function writeSimpleOneSymbol(symbol) {
    writeBits(1, 1); // simple code
    writeBits(0, 1); // num_symbols - 1 = 0 (1 symbol)
    writeBits(1, 1); // is_first_8bits = 1
    writeBits(symbol & 0xff, 8);
  }

  // transform_present=0, color_cache=0, meta_prefix=0
  writeBits(0, 1);
  writeBits(0, 1);
  writeBits(0, 1);
  // 5 prefix codes: green=0, red=255, blue=0, alpha=255, distance=0
  writeSimpleOneSymbol(0);
  writeSimpleOneSymbol(255);
  writeSimpleOneSymbol(0);
  writeSimpleOneSymbol(255);
  writeSimpleOneSymbol(0);

  if (bitPos > 0) {
    bytes.push(currentByte);
  }
  // RIFF chunks are padded to even byte lengths
  const vp8lHeader = Buffer.from([0x2f, 0x00, 0x00, 0x00, 0x00]); // 1x1, no alpha flag, version 0
  const vp8lPayload = Buffer.concat([vp8lHeader, Buffer.from(bytes)]);
  const paddedPayload =
    vp8lPayload.length % 2 === 1 ? Buffer.concat([vp8lPayload, Buffer.from([0x00])]) : vp8lPayload;

  const chunkHeader = Buffer.alloc(8);
  chunkHeader.write('VP8L', 0, 'ascii');
  chunkHeader.writeUInt32LE(vp8lPayload.length, 4);

  const riffHeader = Buffer.alloc(12);
  riffHeader.write('RIFF', 0, 'ascii');
  riffHeader.writeUInt32LE(4 + chunkHeader.length + paddedPayload.length, 4);
  riffHeader.write('WEBP', 8, 'ascii');

  return Buffer.concat([riffHeader, chunkHeader, paddedPayload]);
}

/**
 * Generates a valid single-page %PDF-1.4 document with accurate xref byte offsets.
 */
export function makeMinimalPdf(text = 'Hello PDF') {
  const escapedText = String(text)
    .replace(/\\/g, '\\\\')
    .replace(/\(/g, '\\(')
    .replace(/\)/g, '\\)');

  const streamBody = `BT\n/F1 12 Tf\n72 720 Td\n(${escapedText}) Tj\nET\n`;
  const objects = [
    '1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n',
    '2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n',
    '3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 5 0 R /Resources << /Font << /F1 4 0 R >> >> >>\nendobj\n',
    '4 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n',
    `5 0 obj\n<< /Length ${Buffer.byteLength(streamBody, 'utf8')} >>\nstream\n${streamBody}endstream\nendobj\n`,
  ];

  const header = '%PDF-1.4\n';
  const parts = [header];
  const offsets = [0];
  let cursor = Buffer.byteLength(header, 'utf8');

  for (const obj of objects) {
    offsets.push(cursor);
    parts.push(obj);
    cursor += Buffer.byteLength(obj, 'utf8');
  }

  const xrefOffset = cursor;
  const xrefLines = [`xref\n0 ${objects.length + 1}\n0000000000 65535 f \n`];
  for (let i = 1; i <= objects.length; i += 1) {
    xrefLines.push(`${String(offsets[i]).padStart(10, '0')} 00000 n \n`);
  }
  const trailer = `trailer\n<< /Size ${objects.length + 1} /Root 1 0 R >>\nstartxref\n${xrefOffset}\n%%EOF\n`;

  parts.push(xrefLines.join(''), trailer);
  return Buffer.from(parts.join(''), 'utf8');
}

/**
 * Generates non-image binary bytes (ELF magic + arbitrary non-UTF-8 bytes).
 */
export function makeNonImageBinary() {
  return Buffer.from([0x7f, 0x45, 0x4c, 0x46, 0x02, 0x01, 0x01, 0x00, 0xff, 0xfe, 0x00, 0x80]);
}

/**
 * Strictly synthetic tokens matching recode-redact@v1 rules.
 */
export const SYNTHETIC_SECRETS = Object.freeze({
  providerApiKey: 'sk-test-0123456789abcdefghij',
  anthropicKey: 'sk-ant-api03-TEST0123456789abcdefghij',
  githubToken: `ghp_${'A1b2C3d4E5'.repeat(4)}`,
  slackToken: 'xoxb-1234567890-testtoken',
  awsAccessKeyId: 'AKIAIOSFODNN7EXAMPLE',
  googleApiKey: 'AIzaSyD-0123456789abcdefghijklmnopqrstu',
  jwt: 'eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3OCJ9.test_sig_0123456789',
  bearer: 'Bearer tok_0123456789abcdef',
  urlCredentials: 'https://testuser:testpass@example.invalid/repo.git',
  envAssignment: 'OPENAI_API_KEY=sk-test-0123456789abcdefghij',
  privateKey: '-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEAtest\n-----END RSA PRIVATE KEY-----',
  jsonSecretField: '{"api_key":"secret-value-0123456789"}',
});

/**
 * Writes a nested directory/file tree (e.g. AGENTS.md hierarchy + @file targets).
 */
export function writeAgentsTree(baseDir, tree) {
  const written = [];
  for (const [relPath, content] of Object.entries(tree)) {
    const absPath = path.resolve(baseDir, relPath);
    fs.mkdirSync(path.dirname(absPath), { recursive: true });
    fs.writeFileSync(absPath, content);
    written.push(absPath);
  }
  return written;
}
