/* SPDX-License-Identifier: GPL-2.0-or-later */
/* Run the locked OpenOCD helper against a stopped CPU and a separate cache.
 * A new server observes the physical registers, never the previous cache. */
#include <assert.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>

enum { ERROR_OK, ERROR_FAIL, IO_FAILURE };
enum { ARMV8_R0, ARMV8_R1 };
enum { TARGET_HALTED = 1, ARM_STATE_AARCH64 = 2 };
struct reg { bool valid, dirty; uint32_t value[1]; };
struct arm { int core_state; struct reg cache[2]; };
struct arm_dpm { int (*prepare)(struct arm_dpm *), (*finish)(struct arm_dpm *); };
struct armv8_common {
	bool is_armv8r;
	struct arm arm;
	struct arm_dpm dpm;
	int (*write_reg_u64)(struct armv8_common *, int, uint64_t);
	int (*read_reg_u64)(struct armv8_common *, int, uint64_t *);
};
struct target { int state; struct armv8_common cpu; };
#define target_to_armv8(t) (&(t)->cpu)
#define LOG_TARGET_ERROR(t, msg) ((void)0)
static uint32_t physical[2];
static int stage, fail_at, finishes, mismatch, missing;

static int transfer(int expected)
{
	assert(++stage == expected);
	return stage == fail_at ? IO_FAILURE : ERROR_OK;
}
static int aarch64_restore_system_control_reg(struct target *t)
{
	assert(t->state == TARGET_HALTED);
	physical[0] = 0xdeadbeef;
	return transfer(1);
}
static int prepare(struct arm_dpm *dpm)
{
	(void)dpm;
	return transfer(2);
}
static int finish(struct arm_dpm *dpm)
{
	(void)dpm;
	assert(++finishes == 1);
	return fail_at == 7 ? IO_FAILURE : ERROR_OK;
}
static struct reg *armv8_reg_current(struct arm *arm, unsigned int n)
{
	assert(n <= 1);
	return (int)n == missing ? NULL : &arm->cache[n];
}
static uint32_t buf_get_u32(const uint32_t *p, unsigned int start, unsigned int width)
{
	assert(start == 0 && width == 32);
	return *p;
}
static int write_reg(struct armv8_common *cpu, int n, uint64_t value)
{
	assert(n == 1 || n == 0);
	assert(value == cpu->arm.cache[n].value[0]);
	int status = transfer(n == 1 ? 3 : 5);
	if (!status)
		physical[n] = value;
	return status;
}
static int read_reg(struct armv8_common *cpu, int n, uint64_t *value)
{
	(void)cpu;
	assert(n == 1 || n == 0);
	*value = physical[n] ^ (n == mismatch);
	return transfer(n == 1 ? 4 : 6);
}

#include "scratch.inc"

static struct target fresh(void)
{
	stage = fail_at = finishes = 0;
	missing = mismatch = -1;
	physical[0] = 0x0803af40;
	physical[1] = 0xea000028;
	return (struct target){
		.state = TARGET_HALTED,
		.cpu = {
			.is_armv8r = true,
			.arm.cache = { { true, true, {0} }, { true, false, {0x08071dd8} } },
			.dpm = { prepare, finish },
			.write_reg_u64 = write_reg, .read_reg_u64 = read_reg
		}
	};
}

int main(void)
{
	struct target t = fresh();
	assert(armv8r_finish_access(&t, ERROR_OK) == ERROR_OK);
	assert(physical[0] == 0 && physical[1] == 0x08071dd8);
	assert(t.cpu.arm.cache[0].dirty && !t.cpu.arm.cache[1].dirty);
	assert(stage == 6 && finishes == 1);

	for (int k = 0; k < 4; k++) {
		t = fresh();
		int result = k == 0 ? IO_FAILURE : ERROR_OK;
		if (k == 1) t.state = 0;
		if (k == 2) t.cpu.is_armv8r = false;
		if (k == 3) t.cpu.arm.core_state = ARM_STATE_AARCH64;
		assert(armv8r_finish_access(&t, result) == result);
		assert(stage == 0 && finishes == 0);
	}
	for (int i = 1; i <= 7; i++) {
		t = fresh();
		fail_at = i;
		assert(armv8r_finish_access(&t, ERROR_OK) != ERROR_OK);
		assert(stage == (i == 7 ? 6 : i) && finishes == (i > 2));
	}
	for (int i = 0; i < 2; i++) {
		for (int k = 0; k < 3; k++) {
			t = fresh();
			if (k == 0) missing = i;
			if (k == 1) t.cpu.arm.cache[i].valid = false;
			if (k == 2) mismatch = i;
			assert(armv8r_finish_access(&t, ERROR_OK) == ERROR_FAIL);
			assert(stage == (i ? 2 : 4) + (k == 2 ? 2 : 0) && finishes == 1);
		}
	}
	puts("PASS: scratch restore, 4 bypass paths, 7 transport faults, 6 cache/readback faults");
	return 0;
}
