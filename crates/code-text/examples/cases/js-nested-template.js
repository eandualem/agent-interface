export function receipt(lines) {
  return `Order ${lines.map((line) => `${line.qty} × ${line.title}`).join(", ")}
Total: ${sum(lines)} credits`;
}
export const currency = "USD";
