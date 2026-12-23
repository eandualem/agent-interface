@router.get(
    "/items/{item}",
    tags=["items"],
)
async def detail(item: str):
    return await lookup(item)
