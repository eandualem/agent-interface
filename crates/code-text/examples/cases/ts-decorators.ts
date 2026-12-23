@service("mail")
export class Mailer {
  @trace
  async deliver(to: string): Promise<void> {
    await sendMessage(to);
  }
}
export const priority = 3;
