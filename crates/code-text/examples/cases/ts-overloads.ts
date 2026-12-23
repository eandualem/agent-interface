export function slug(input: string): string;
export function slug(input: URL): string;
export function slug(input: string | URL): string {
  return String(input).toLowerCase().replace(/[^a-z]+/g, "-");
}
export type Slug = ReturnType<typeof slug>;
