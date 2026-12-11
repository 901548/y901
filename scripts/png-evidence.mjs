import { createHash } from 'node:crypto';
import { deflateSync } from 'node:zlib';

export const PNG_MAGIC = Buffer.from([
  0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a,
]);

const CRC_TABLE = Uint32Array.from({ length: 256 }, (_, value) => {
  let crc = value;
  for (let bit = 0; bit < 8; bit++) {
    crc = crc & 1 ? 0xedb88320 ^ (crc >>> 1) : crc >>> 1;
  }
  return crc >>> 0;
});

function crc32(bytes) {
  let crc = 0xffffffff;
  for (const byte of bytes) {
    crc = CRC_TABLE[(crc ^ byte) & 0xff] ^ (crc >>> 8);
  }
  return (crc ^ 0xffffffff) >>> 0;
}

function pngChunk(type, data) {
  const typeBytes = Buffer.from(type, 'ascii');
  const chunk = Buffer.alloc(12 + data.length);
  chunk.writeUInt32BE(data.length, 0);
  typeBytes.copy(chunk, 4);
  data.copy(chunk, 8);
  chunk.writeUInt32BE(crc32(Buffer.concat([typeBytes, data])), 8 + data.length);
  return chunk;
}

function assertDimension(name, value) {
  if (!Number.isInteger(value) || value <= 0 || value > 10000) {
    throw new Error(`${name} must be an integer in 1..10000: ${value}`);
  }
}

export function encodePng({ width, height, seed = 0 }) {
  assertDimension('width', width);
  assertDimension('height', height);
  const stride = width * 3 + 1;
  const raw = Buffer.alloc(stride * height);
  for (let y = 0; y < height; y++) {
    const row = y * stride;
    raw[row] = 0;
    for (let x = 0; x < width; x++) {
      const offset = row + 1 + x * 3;
      raw[offset] = (x * 5 + y * 3 + seed * 17) & 0xff;
      raw[offset + 1] = (x * 2 + y * 7 + seed * 31) & 0xff;
      raw[offset + 2] = (x * 11 + y + seed * 47) & 0xff;
    }
  }

  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(width, 0);
  ihdr.writeUInt32BE(height, 4);
  ihdr[8] = 8;
  ihdr[9] = 2;
  ihdr[10] = 0;
  ihdr[11] = 0;
  ihdr[12] = 0;

  return Buffer.concat([
    PNG_MAGIC,
    pngChunk('IHDR', ihdr),
    pngChunk('IDAT', deflateSync(raw)),
    pngChunk('IEND', Buffer.alloc(0)),
  ]);
}

export function inspectPng(bytes) {
  if (!Buffer.isBuffer(bytes)) {
    throw new Error('input is not a Buffer');
  }
  if (
    bytes.length < PNG_MAGIC.length ||
    !bytes.subarray(0, PNG_MAGIC.length).equals(PNG_MAGIC)
  ) {
    throw new Error('PNG signature is missing');
  }

  let offset = PNG_MAGIC.length;
  let chunkIndex = 0;
  let width = 0;
  let height = 0;
  let bitDepth = 0;
  let colorType = 0;
  let interlace = 0;
  let sawHeader = false;
  let sawImageData = false;
  let sawEnd = false;

  while (offset < bytes.length) {
    if (bytes.length - offset < 12) {
      throw new Error(`truncated chunk at byte ${offset}`);
    }
    const length = bytes.readUInt32BE(offset);
    const typeOffset = offset + 4;
    const dataOffset = offset + 8;
    const crcOffset = dataOffset + length;
    const endOffset = crcOffset + 4;
    if (endOffset > bytes.length) {
      throw new Error(`truncated chunk data at byte ${offset}`);
    }

    const type = bytes.toString('ascii', typeOffset, dataOffset);
    if (!/^[A-Za-z]{4}$/.test(type)) {
      throw new Error(`invalid chunk type at byte ${offset}`);
    }
    const expectedCrc = bytes.readUInt32BE(crcOffset);
    const actualCrc = crc32(bytes.subarray(typeOffset, crcOffset));
    if (expectedCrc !== actualCrc) {
      throw new Error(`${type} CRC mismatch`);
    }

    if (chunkIndex === 0 && type !== 'IHDR') {
      throw new Error('IHDR is not the first chunk');
    }
    if (type === 'IHDR') {
      if (sawHeader) throw new Error('duplicate IHDR');
      if (length !== 13) throw new Error(`IHDR length is ${length}, expected 13`);
      width = bytes.readUInt32BE(dataOffset);
      height = bytes.readUInt32BE(dataOffset + 4);
      bitDepth = bytes[dataOffset + 8];
      colorType = bytes[dataOffset + 9];
      const compression = bytes[dataOffset + 10];
      const filter = bytes[dataOffset + 11];
      interlace = bytes[dataOffset + 12];
      if (width === 0 || height === 0) {
        throw new Error(`IHDR dimensions are empty: ${width}x${height}`);
      }
      const allowedDepths = {
        0: [1, 2, 4, 8, 16],
        2: [8, 16],
        3: [1, 2, 4, 8],
        4: [8, 16],
        6: [8, 16],
      };
      if (!allowedDepths[colorType]?.includes(bitDepth)) {
        throw new Error(`invalid color type/bit depth: ${colorType}/${bitDepth}`);
      }
      if (compression !== 0 || filter !== 0 || ![0, 1].includes(interlace)) {
        throw new Error('IHDR uses an unsupported compression/filter/interlace');
      }
      sawHeader = true;
    } else if (type === 'IDAT') {
      if (!sawHeader) throw new Error('IDAT appears before IHDR');
      sawImageData = true;
    } else if (type === 'IEND') {
      if (length !== 0) throw new Error(`IEND length is ${length}, expected 0`);
      sawEnd = true;
      if (endOffset !== bytes.length) {
        throw new Error('trailing bytes after IEND');
      }
    }

    chunkIndex++;
    offset = endOffset;
    if (sawEnd) break;
  }

  if (!sawHeader) throw new Error('IHDR is missing');
  if (!sawImageData) throw new Error('IDAT is missing');
  if (!sawEnd) throw new Error('IEND is missing');

  return {
    width,
    height,
    bitDepth,
    colorType,
    interlace,
    bytes: bytes.length,
    sha256: createHash('sha256').update(bytes).digest('hex'),
  };
}
