const protocol = /https?:[/][/]/i;
export function ratio(url, used, limit) {
  const usedFraction = used / limit;
  return protocol.test(url) ? usedFraction / 2 : 0;
}
