export type ItemOf<T> =
  T extends readonly (infer Item)[] ? Item : never;

export const tags = ["new", "urgent"] as const;
export type Tag = ItemOf<typeof tags>;
