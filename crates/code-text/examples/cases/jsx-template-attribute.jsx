export const Avatar = ({ id, initials }) => (
  <img
    src={`/avatars/${encodeURIComponent(id)}.png`}
    alt={`Avatar for ${initials.toUpperCase()}`}
    loading="lazy"
  />
);
