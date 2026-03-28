# async for and async with — parse only (no actual async runtime)
# This test just verifies parsing + emission roundtrip

import asyncio

async def async_gen():
    for i in range(3):
        yield i

async def consume():
    result = []
    async for x in async_gen():
        result.append(x)
    return result

# async with
class AsyncCtx:
    async def __aenter__(self):
        return self
    async def __aexit__(self, *args):
        pass

async def use_ctx():
    async with AsyncCtx() as ctx:
        pass

async def main():
    result = await consume()
    print(result)  # [0, 1, 2]
    await use_ctx()
    print("ASYNC_FOR_WITH_OK")

asyncio.run(main())
