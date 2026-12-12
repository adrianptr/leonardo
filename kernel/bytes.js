// Helpers shared by the drivers, to read and write numbers inside byte arrays
// (little endian, as most on disk formats and devices use) and to convert text.

export class Bytes {
  static u16(b, o) {
    return b[o] | (b[o + 1] << 8);
  }

  static u32(b, o) {
    return (b[o] | (b[o + 1] << 8) | (b[o + 2] << 16) | (b[o + 3] << 24)) >>> 0;
  }

  // A 48 bit number, the size of an NTFS file reference.
  static u48(b, o) {
    return Bytes.u32(b, o) + Bytes.u16(b, o + 4) * 4294967296;
  }

  static u64(b, o) {
    return Bytes.u32(b, o) + Bytes.u32(b, o + 4) * 4294967296;
  }

  static put16(b, o, v) {
    b[o] = v & 0xff;
    b[o + 1] = (v >>> 8) & 0xff;
  }

  static put32(b, o, v) {
    Bytes.put16(b, o, v & 0xffff);
    Bytes.put16(b, o + 2, (v >>> 16) & 0xffff);
  }

  static put64(b, o, v) {
    Bytes.put32(b, o, v >>> 0);
    Bytes.put32(b, o + 4, Math.floor(v / 4294967296));
  }

  // UTF-16 code units as text, length is in units.
  static utf16(b, from, length) {
    let text = "";
    for (let i = 0; i < length; i++) {
      text += String.fromCharCode(Bytes.u16(b, from + i * 2));
    }
    return text;
  }

  // Characters up to the first zero byte.
  static ascii(b, from, to) {
    let text = "";
    for (let i = from; i < to && b[i] !== 0; i++) {
      text += String.fromCharCode(b[i]);
    }
    return text;
  }

  // Bytes as lowercase hexadecimal.
  static hex(b, from, length) {
    let text = "";
    for (let i = 0; i < length; i++) {
      text += (b[from + i] < 16 ? "0" : "") + b[from + i].toString(16);
    }
    return text;
  }

  // Whether two byte arrays hold the same bytes.
  static equal(a, b) {
    if (a.length !== b.length) {
      return false;
    }
    for (let i = 0; i < a.length; i++) {
      if (a[i] !== b[i]) {
        return false;
      }
    }
    return true;
  }
}

export class Utf8 {
  static encode(text) {
    const bytes = [];
    for (const ch of text) {
      const c = ch.codePointAt(0);
      if (c < 0x80) {
        bytes.push(c);
      } else if (c < 0x800) {
        bytes.push(0xc0 | (c >> 6), 0x80 | (c & 63));
      } else if (c < 0x10000) {
        bytes.push(0xe0 | (c >> 12), 0x80 | ((c >> 6) & 63), 0x80 | (c & 63));
      } else {
        bytes.push(0xf0 | (c >> 18), 0x80 | ((c >> 12) & 63), 0x80 | ((c >> 6) & 63), 0x80 | (c & 63));
      }
    }
    return new Uint8Array(bytes);
  }

  static decode(bytes) {
    // Text is built from blocks of code units, adding one character at a time
    // would copy the whole text again and again.
    let text = "";
    let units = [];
    for (let i = 0; i < bytes.length; ) {
      const b = bytes[i];
      let c;
      let n;
      if (b < 0x80) {
        c = b;
        n = 1;
      } else if (b >= 0xf0) {
        c = ((b & 7) << 18) | ((bytes[i + 1] & 63) << 12) | ((bytes[i + 2] & 63) << 6) | (bytes[i + 3] & 63);
        n = 4;
      } else if (b >= 0xe0) {
        c = ((b & 15) << 12) | ((bytes[i + 1] & 63) << 6) | (bytes[i + 2] & 63);
        n = 3;
      } else if (b >= 0xc0) {
        c = ((b & 31) << 6) | (bytes[i + 1] & 63);
        n = 2;
      } else {
        c = 0xfffd;
        n = 1;
      }
      if (c > 0xffff) {
        units.push(0xd800 + ((c - 0x10000) >> 10), 0xdc00 + ((c - 0x10000) & 0x3ff));
      } else {
        units.push(c);
      }
      if (units.length >= 1024) {
        text += String.fromCharCode(...units);
        units = [];
      }
      i += n;
    }
    return units.length > 0 ? text + String.fromCharCode(...units) : text;
  }
}

