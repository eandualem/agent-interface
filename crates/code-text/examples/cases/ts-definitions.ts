export type Status = "queued" | "sent";
export interface Ticket { status: Status }
export const DEFAULT_STATUS: Status = "queued";

export function markSent(ticket: Ticket): Ticket {
  return { ...ticket, status: "sent" };
}
