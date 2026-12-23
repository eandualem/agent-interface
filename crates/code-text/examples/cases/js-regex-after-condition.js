export function accountKey(value) {
  if (typeof value !== "string") return null;
  if (!value.includes(":")) return /^acct-[0-9]+$/i.test(value) ? value : null;
  return value.slice(value.indexOf(":") + 1);
}
