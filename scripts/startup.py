import statistics
import subprocess
import sys
import time

binary, runs = sys.argv[1], int(sys.argv[2])
env = {"INGOT_STARTUP_PROBE": "1", "PATH": "/usr/bin:/bin", "HOME": __import__("os").environ["HOME"]}
walls, inner = [], []
for _ in range(runs):
    t0 = time.perf_counter()
    p = subprocess.Popen([binary], stdout=subprocess.PIPE, env=env, text=True)
    line = p.stdout.readline()
    walls.append((time.perf_counter() - t0) * 1000)
    p.wait(timeout=20)
    if line.startswith("first_frame_ms"):
        inner.append(float(line.split()[1]))
print(f"first frame, wall clock from spawn: first run {walls[0]:.0f} ms, median {statistics.median(walls):.0f} ms, min {min(walls):.0f} ms, max {max(walls):.0f} ms over {runs} runs")
print(f"first frame, from main(): median {statistics.median(inner):.0f} ms")
