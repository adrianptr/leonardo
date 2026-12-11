// High level Array methods written in JavaScript.
//
// These are the candidates for moving out of the native engine, see the rule in
// docs/architecture.md. They are plain functions that take the array as `this`,
// so they can be measured against the native versions before anything is
// installed on Array.prototype.

const methods = {
  forEach(callback, thisArg) {
    const length = this.length;
    for (let i = 0; i < length; i++) {
      callback.call(thisArg, this[i], i, this);
    }
  },

  map(callback, thisArg) {
    const length = this.length;
    const out = new Array(length);
    for (let i = 0; i < length; i++) {
      out[i] = callback.call(thisArg, this[i], i, this);
    }
    return out;
  },

  filter(callback, thisArg) {
    const length = this.length;
    const out = [];
    for (let i = 0; i < length; i++) {
      const item = this[i];
      if (callback.call(thisArg, item, i, this)) out.push(item);
    }
    return out;
  },

  reduce(callback, ...initial) {
    const length = this.length;
    let i = 0;
    let acc;
    if (initial.length > 0) {
      acc = initial[0];
    } else {
      if (length === 0) throw new TypeError("reduce of an empty array with no initial value");
      acc = this[i++];
    }
    for (; i < length; i++) {
      acc = callback(acc, this[i], i, this);
    }
    return acc;
  },

  some(callback, thisArg) {
    const length = this.length;
    for (let i = 0; i < length; i++) {
      if (callback.call(thisArg, this[i], i, this)) return true;
    }
    return false;
  },

  every(callback, thisArg) {
    const length = this.length;
    for (let i = 0; i < length; i++) {
      if (!callback.call(thisArg, this[i], i, this)) return false;
    }
    return true;
  },

  find(callback, thisArg) {
    const length = this.length;
    for (let i = 0; i < length; i++) {
      const item = this[i];
      if (callback.call(thisArg, item, i, this)) return item;
    }
    return undefined;
  },
};

methods;
