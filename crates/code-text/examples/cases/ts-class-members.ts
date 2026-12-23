export class Queue<T> {
  private readonly items: T[] = [];

  enqueue(item: T): void {
    this.items.push(item);
  }

  drain(
    consume: (value: T) => void,
  ): number {
    for (const item of this.items) consume(item);
    return this.items.length;
  }
}
