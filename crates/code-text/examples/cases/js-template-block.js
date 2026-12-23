export const banner = (user) => `Hello ${(() => {
  // Some customers leave the display name blank.
  const label = user.name ?? "guest";
  return label.trim();
})()}, welcome back.`;
export const duration = 15;
