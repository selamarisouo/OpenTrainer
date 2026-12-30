"""自测假目标进程（涵盖整数、近似浮点、动态变化值、指针链、AOB 补丁目标与 Naninovel 模拟结构）。
Rust 集成测试 spawn 本文件；启动打一行 JSON，之后响应 stdin：state/quit。"""
import ctypes
import json
import os
import struct
import sys
import threading
import time

MAGIC = 0x12345678


def main():
    buf1 = ctypes.create_string_buffer(128)
    struct.pack_into('<i', buf1, 0, MAGIC)
    struct.pack_into('<i', buf1, 4, MAGIC)
    struct.pack_into('<i', buf1, 8, 42)
    struct.pack_into('<d', buf1, 16, 3.141592653589793)
    struct.pack_into('<i', buf1, 32, 7)
    aob_sentinel = bytes([0x48, 0x8B, 0x05, 0xAA, 0xBB, 0xCC, 0xDD, 0x89, 0x02, 0x48, 0x8B, 0x05])
    ctypes.memmove(ctypes.addressof(buf1) + 40, aob_sentinel, len(aob_sentinel))
    # 浮点近似血量（屏幕显示 100，内存为 99.94）与邻近属性（蓝量 55.5、金币 7777）
    struct.pack_into('<f', buf1, 64, 99.94)
    struct.pack_into('<f', buf1, 68, 55.5)
    struct.pack_into('<i', buf1, 72, 7777)
    # 专供 AOB 代码补丁验收的唯一字节序列（运行时逐字节写入，避免 Python 常量池出现重复副本）
    encoded_patch = (0xA6, 0x5A, 0x09, 0x94, 0x8B, 0xF8, 0xEB, 0xBA, 0xC5, 0x96)
    for idx, b in enumerate(encoded_patch):
        buf1[80 + idx] = b ^ 0x55

    buf2 = ctypes.create_string_buffer(64)
    struct.pack_into('<q', buf2, 0, 1000)
    struct.pack_into('<i', buf2, 16, 0)
    struct.pack_into('<i', buf2, 24, 100)
    # 专供未知初始值筛选的隐藏体力条数值
    struct.pack_into('<i', buf2, 32, 4321)

    def make_dotnet_str(s):
        raw = struct.pack('<QQi', 0x00007FF000000000, 0, len(s)) + s.encode('utf-16-le')
        b = ctypes.create_string_buffer(raw, len(raw))
        return b

    nv_name = make_dotnet_str('PlayerMoney')
    nv_value = make_dotnet_str('500')
    nv_entry = ctypes.create_string_buffer(
        struct.pack('<iiQQ', 1, -1, ctypes.addressof(nv_name), ctypes.addressof(nv_value)),
        24,
    )

    state = {'running': True}

    def ticker():
        n = 1000
        while state['running']:
            n += 7
            struct.pack_into('<q', buf2, 0, n)
            time.sleep(0.05)

    threading.Thread(target=ticker, daemon=True).start()

    def hexs(buf, n):
        return ctypes.string_at(ctypes.addressof(buf), n).hex()

    print(
        json.dumps(
            {
                'pid': os.getpid(),
                'buf1': ctypes.addressof(buf1),
                'buf1_hex': hexs(buf1, 64),
                'buf2': ctypes.addressof(buf2),
                'buf2_hex': hexs(buf2, 64),
                'magic': MAGIC,
                'hp_float_addr': ctypes.addressof(buf1) + 64,
                'patch_addr': ctypes.addressof(buf1) + 80,
                'hidden_addr': ctypes.addressof(buf2) + 32,
                'nv_name': ctypes.addressof(nv_name),
                'nv_value': ctypes.addressof(nv_value),
                'nv_entry': ctypes.addressof(nv_entry),
            }
        ),
        flush=True,
    )

    for line in sys.stdin:
        cmd = line.strip()
        if cmd == 'state':
            print(json.dumps({'buf1_hex': hexs(buf1, 128), 'buf2_hex': hexs(buf2, 64)}), flush=True)
        elif cmd == 'quit':
            break
    state['running'] = False


if __name__ == '__main__':
    main()
