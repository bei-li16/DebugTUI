/* SPDX-License-Identifier: GPL-2.0-or-later */
/* Include one staged suite to reuse its actual fixture, I/O and transfer entry. */
#include <stdint.h>
#include <string.h>
static int replay_debug(void *context, uint32_t offset, uint32_t *value);
#if defined(MODEL_R52_SELECTOR) || defined(MODEL_VFP)
static int replay_execute(void *context, uint32_t opcode);
#endif
#define main run_suite
#include "model.c"
#undef main

#define R52 UINT32_C(0x411fd134)
#define R52_PLUS UINT32_C(0x410fd161)
#define PART_SWAP ((R52 ^ R52_PLUS) & UINT32_C(0x0000fff0))
#if defined(REPLAY_D13)
#define BASE_MIDR R52
#elif defined(REPLAY_D16)
#define BASE_MIDR R52_PLUS
#else
#error Unknown replay chip
#endif

static unsigned int dscr_reads, midr_reads, change_at;

/* Pass through the locked suite. Only supplemental transactions switch the
 * PartNum, retaining implementer, architecture, variant and revision. */
static int replay_debug(void *context, uint32_t offset, uint32_t *value)
{
	int status = read_debug(context, offset, value);
	if (status == 0 && offset == 0x088)
		dscr_reads++;
	if (status == 0 && offset == 0xd00) {
		midr_reads++;
		if (change_at && midr_reads >= change_at)
			*value ^= PART_SWAP;
	}
	return status;
}

#ifdef MODEL_VFP
static unsigned int fpsid_reads;
static int replay_execute(void *context, uint32_t opcode)
{
	if (opcode == 0xeef00a10) /* VMRS R0, FPSID */
		fpsid_reads++;
	return execute(context, opcode);
}
#elif defined(MODEL_R52_SELECTOR)
/* Check every executed selector event against an independent opcode sequence.
 * Even a faulting transfer must be a prefix of the correct sequence. */
static int replay_execute(void *context, uint32_t opcode)
{
	const struct fixture *f = context;
	const uint32_t read = f->bank ? 0xee960f32 : 0xee160f32;
	const uint32_t write = f->bank ? 0xee860f32 : 0xee060f32;
	const uint32_t bar = f->bank ? 0xee960f13 : 0xee160f13;
	const uint32_t lar = f->bank ? 0xee960f33 : 0xee160f33;
	const uint32_t isb = 0xf3bf8f6f; /* T32, not a CP15 barrier */
	if (opcode == read || opcode == write || opcode == isb || opcode == bar || opcode == lar) {
		const uint32_t keep[] = {read, isb, read, bar, lar, read};
		const uint32_t switch_back[] = {read, isb, write, isb, read, bar, lar, write, isb, read};
		unsigned int next = f->reads + f->writes + f->barriers + f->data_reads;
		if (f->original == f->index)
			assert(next < sizeof(keep) / sizeof(keep[0]) && opcode == keep[next]);
		else
			assert(next < sizeof(switch_back) / sizeof(switch_back[0]) && opcode == switch_back[next]);
		if (opcode == write) {
			assert(f->r0 == (f->writes ? f->original : f->index));
			assert(f->midr_reads == f->writes + 2);
		}
	}
	return execute(context, opcode);
}
#endif

/* A by-value fixture resets all physical counters on every attempt. A change
 * at read N must be uncertain; a stale preview must instead be a safe refusal. */
static void check_identity(struct fixture f, int expected, unsigned int drift)
{
#if defined(MODEL_BANKED)
	struct armv8_debugtui_banked_result result;
#elif defined(MODEL_GIC)
	struct armv8_debugtui_gic_result result;
#elif defined(MODEL_PMU)
	struct armv8_debugtui_pmu_result result;
#elif defined(MODEL_R52)
	struct armv8_debugtui_r52_result result;
#elif defined(MODEL_R52_SELECTOR)
	struct armv8_debugtui_r52_selector_result result;
#elif defined(MODEL_TIMER)
	struct armv8_debugtui_timer_result result;
#elif defined(MODEL_VFP)
	struct armv8_debugtui_vfp_result result;
#elif defined(MODEL_VFP_WRITE)
	struct armv8_debugtui_vfp_write_result result;
#else
#error Unknown MIDR model
#endif
	dscr_reads = midr_reads = 0;
	change_at = drift;
	unsigned int expected_reads = drift ? drift : (expected > 0 ? 1 : 2);
	bool uncertain = !drift;
	unsigned char untouched[sizeof(result)];
	memset(&result, 0xa5, sizeof(result));
	memcpy(untouched, &result, sizeof(result));
#if defined(MODEL_BANKED)
	struct armv8_debugtui_banked_io io = io_for(&f);
	int status = armv8_debugtui_bank_transfer(&io, armv8_debugtui_bank_find("sp_irq"), &result, &uncertain);
#elif defined(MODEL_R52_SELECTOR)
	int status = transfer(&f, f.count, &result, &uncertain);
	assert(f.r0 == 0x11223344);
	if (expected > 0) {
		assert(!f.reads && !f.writes && !f.barriers && !f.data_reads);
	} else if (f.original != f.index && drift == 2) {
		assert(!f.writes && !f.data_reads && f.selector == f.original);
	} else if (f.original != f.index && drift == 3) {
		assert(f.writes == 1 && f.data_reads == 2 && f.selector == f.index);
	} else {
		assert(f.writes == (f.original == f.index ? 0u : 2u));
		assert(f.reads == 3 && f.data_reads == 2 && f.selector == f.original);
		assert(f.barriers == 1 + f.writes);
		expected_reads = 2 + f.writes;
	}
#elif defined(MODEL_VFP)
	int status = transfer(&f, "d0", &result, &uncertain);
#elif defined(MODEL_VFP_WRITE)
	struct fixture before = f;
	bool unsent = expected > 0 || (drift && drift <= 3);
	bool sent = unsent; /* initialize opposite to the expected output */
	int status = transfer(&f, "q15", "0x0123456789abcdeffedcba9876543210", &result, &sent, &uncertain);
	if (unsent) {
		assert(!sent && !f.writes && !memcmp(f.d, before.d, sizeof(f.d)));
		if (expected > 0)
			assert(f.operations == 2); /* EDSCR and MIDR only, no CPU access. */
	} else if (drift == 4) {
		assert(sent && f.writes == 1 && f.d[30] == UINT64_C(0xfedcba9876543210));
		assert(f.d[31] == before.d[31]);
	} else {
		assert(sent && f.writes == 2);
		expected_reads = drift ? drift : 6; /* Readback checks identity before injection. */
	}
	assert(!memcmp(f.gpr, before.gpr, sizeof(f.gpr)));
#else
	int status = transfer(&f, &result, &uncertain);
#endif
	change_at = 0;
	assert(status == expected && uncertain == (drift != 0));
	assert(midr_reads == expected_reads);
	if (expected_reads == 1)
		assert(dscr_reads == 1 && f.operations == 2);
	if (expected != 0) {
		assert(memcmp(untouched, &result, sizeof(result)) == 0);
		return;
	}
#if defined(MODEL_VFP_WRITE)
	assert(result.before.midr == f.midr && result.observed.midr == f.midr);
#elif defined(MODEL_R52_SELECTOR)
	assert(result.proof.midr == f.midr && result.proof.capacity == f.capacity);
	assert(result.original == f.original && result.restored == f.original);
#else
	assert(midr_reads == 2 && result.midr == f.midr);
#ifdef MODEL_R52
	assert(result.value == f.midr);
#endif
#endif
}

#ifdef MODEL_PMU
static void check_wrong_pmcr(uint32_t midr, uint32_t pmcr)
{
	struct fixture f = fresh(22);
	f.midr = midr;
	f.proof[3] = pmcr;
	struct armv8_debugtui_pmu_result result;
	unsigned char untouched[sizeof(result)];
	memset(&result, 0xa5, sizeof(result));
	memcpy(untouched, &result, sizeof(result));
	bool uncertain = true;
	assert(transfer(&f, &result, &uncertain) == DEBUGTUI_PMU_UNSUPPORTED && !uncertain);
	assert(f.injected == 6 && !f.data_reads);
	assert(memcmp(untouched, &result, sizeof(result)) == 0);
}
#endif

#ifdef MODEL_VFP
static void check_fpsid(void)
{
	struct fixture f = fresh();
	struct armv8_debugtui_vfp_result result;
	bool uncertain = true;
	midr_reads = fpsid_reads = 0;
	assert(transfer(&f, "fpsid", &result, &uncertain) == 0 && !uncertain);
	assert(fpsid_reads == 1 && !f.data_reads);
	assert(midr_reads == 2 && result.midr == BASE_MIDR);
	assert(result.words[0] == (BASE_MIDR == R52 ? 0x41034025u : 0x41034021u));
	printf("PASS: same receipt MIDR 0x%08x FPSID 0x%08x\n", (unsigned int)result.midr,
		(unsigned int)result.words[0]);
}
#endif

#if defined(MODEL_VFP_WRITE) && defined(REPLAY_D16)
/* Do not run the D13 success suite here. Legacy write-2 accepting D16 was a
 * protocol limitation, never a host write grant. Exercise write-3 refusals. */
int main(void)
{
	check_fpscr("0x410fd161");
	struct fixture f = fresh();
	assert(f.midr == R52_PLUS && f.expected_midr == R52);
	check_identity(f, DEBUGTUI_VFP_IDENTITY_CHANGED, 0); /* D13 preview, live D16 */
	f.expected_midr = R52_PLUS;
	check_identity(f, DEBUGTUI_VFP_IDENTITY_CHANGED, 0); /* direct D16 request */
	puts("PASS: D16 VFP write refused for D13 preview and direct D16; sent=false, writes=0");
	return 0;
}
#else
static void check_cases(struct fixture f)
{
	assert(f.midr == BASE_MIDR);
#if defined(MODEL_R52_SELECTOR) || defined(MODEL_VFP_WRITE)
	assert(f.expected_midr == BASE_MIDR);
#endif
	check_identity(f, 0, 0);
	/* Every external MIDR after the first: before writes, between Q halves,
	 * before selector restoration and on final readback, as applicable. */
#if defined(MODEL_R52_SELECTOR)
	unsigned int reads = f.original == f.index ? 2 : 4;
#elif defined(MODEL_VFP_WRITE)
	unsigned int reads = 6;
#else
	unsigned int reads = 2;
#endif
	for (unsigned int at = 2; at <= reads; at++)
		check_identity(f, -1, at);

	/* A stale preview must not authorize even a same-capacity selector change. */
#if defined(MODEL_R52_SELECTOR) || defined(MODEL_VFP_WRITE)
	const uint32_t mismatches[] = {PART_SWAP, 0x00800000, 0x00000008};
	for (unsigned int i = 0; i < sizeof(mismatches) / sizeof(mismatches[0]); i++) {
		f.midr = BASE_MIDR ^ mismatches[i];
#ifdef MODEL_R52_SELECTOR
		check_identity(f, DEBUGTUI_R52_IDENTITY_CHANGED, 0);
#else
		check_identity(f, DEBUGTUI_VFP_IDENTITY_CHANGED, 0);
#endif
	}
#endif
	/* Stable synthetic variant, revision, and the other stepping used as
	 * the destination of the opposite chip's PartNum-only switch. */
	const uint32_t steppings[] = {0x00800000, 0x00000008, (R52 ^ R52_PLUS) & 0x00f0000f};
	for (unsigned int i = 0; i < sizeof(steppings) / sizeof(steppings[0]); i++) {
		f.midr = BASE_MIDR ^ steppings[i];
#if defined(MODEL_R52_SELECTOR) || defined(MODEL_VFP_WRITE)
		f.expected_midr = f.midr;
#endif
		check_identity(f, 0, 0);
	}
	const uint32_t invalid[] = {0x410fd034, BASE_MIDR ^ 0x10000000, BASE_MIDR ^ 0x00010000};
	for (unsigned int i = 0; i < sizeof(invalid) / sizeof(invalid[0]); i++) {
		f.midr = invalid[i];
#if defined(MODEL_R52_SELECTOR) || defined(MODEL_VFP_WRITE)
		f.expected_midr = f.midr; /* Test the family gate, not a stale preview. */
#endif
		check_identity(f, 1, 0); /* unsupported, before injection */
	}
}

int main(void)
{
	if (run_suite() != 0)
		return 1;
#if defined(MODEL_BANKED)
	check_cases(fixture(0x1a));
#elif defined(MODEL_GIC)
	check_cases(fresh(11));
#elif defined(MODEL_PMU)
	check_cases(fresh(22));
	check_wrong_pmcr(R52_PLUS, 0x41132048);
	check_wrong_pmcr(R52, 0x41162048);
	puts("PASS: D16/IDCODE 13 and D13/IDCODE 16 refused before PMU data");
#elif defined(MODEL_R52)
	check_cases(fresh("midr", 0xee100f10));
#elif defined(MODEL_R52_SELECTOR)
	for (unsigned int bank = 0; bank < 2; bank++) {
		check_cases(fresh(bank, 24, 3, 3));
		check_cases(fresh(bank, 24, 3, 1));
	}
	puts("PASS: both selector banks, keep/switch, ordered T32 ISB, stale previews and pre-write drift");
#elif defined(MODEL_TIMER)
	check_cases(fresh(9, 2));
#elif defined(MODEL_VFP)
	check_cases(fresh());
	check_fpsid();
#elif defined(MODEL_VFP_WRITE)
	check_cases(fresh());
	puts("PASS: D13 Q write checks MIDR before each half; no second write on drift");
#endif
	printf("PASS: full MIDR 0x%08x, stable variant/revision, non-family refusals, PartNum-only drift to 0x%08x withheld\n",
		(unsigned int)BASE_MIDR, (unsigned int)(BASE_MIDR ^ PART_SWAP));
	return 0;
}
#endif
