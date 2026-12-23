export interface Envelope<T> {
  payload: T;
}
export function unwrap<T>(item: Envelope<T>): T {
  return item.payload;
}
export const label = unwrap<string>({ payload: "ready" });
