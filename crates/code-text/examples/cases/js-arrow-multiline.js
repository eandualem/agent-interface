export const totalPrice = (
  items,
  taxRate = 0.08,
) => {
  return items.reduce((sum, item) => sum + item.price, 0) * (1 + taxRate);
};
export const isOrder = (value) => Array.isArray(value.items);
