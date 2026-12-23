export const cache = {
  entries: new Map(),
  get size() {
    return this.entries.size;
  },
  async load(key) {
    return await loadEntry(key);
  },
  clear() {
    this.entries.clear();
  },
};
