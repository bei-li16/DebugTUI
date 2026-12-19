/* SPDX-License-Identifier: GPL-2.0-or-later */
/* Include one staged suite to reuse its actual fixture, I/O and transfer entry. */
#include <stdint.h>
#include <string.h>
static int replay_debug(void *context, uint32_t offset, uint32_t *value);
#define main run_suite
#include "model.c"
#undef main

#define R52 UINT32_C(0x411fd134)
#define R52_PLUS UINT32_C(0x410fd161)

static unsigned int dscr_reads, midr_reads, change_at;

/* Pass through the entire original suite. Only the extra identity-change case
 * switches cores. Both MIDRs are legal, so a family check alone cannot pass. */
static int replay_debug(void *context, uint32_t offset, uint32_t *value)
{
	int status = read_debug(context, offset, value);
	if (status == 0 && offset == 0x088)
		dscr_reads++;
	if (status == 0 && offset == 0xd00) {
		midr_reads++;
		if (change_at && midr_reads >= change_at)
			*value = R52;
	}
	return status;
}

#ifdef MODEL_VFP_WRITE
/* The full success and fault suite runs on D13. D16 is a refusal case for
 * every v2 storage view, including when the caller omits the expected MIDR. */
int main(void)
{
	assert(fresh().midr == R52_PLUS);
	check_writer_refused(R52_PLUS, "0x410fd161", DEBUGTUI_VFP_UNSUPPORTED);
	check_writer_refused(R52_PLUS, NULL, DEBUGTUI_VFP_UNSUPPORTED);
	check_writer_refused(R52_PLUS, "0x411fd134", DEBUGTUI_VFP_IDENTITY_CHANGED);
	check_writer_refused(R52, "0x410fd161", DEBUGTUI_VFP_IDENTITY_CHANGED);
	check_writer_refused(0x410fd034, NULL, DEBUGTUI_VFP_UNSUPPORTED);
	check_writer_refused(0x510fd161, NULL, DEBUGTUI_VFP_UNSUPPORTED);
	check_writer_refused(0x410ed161, NULL, DEBUGTUI_VFP_UNSUPPORTED);
	assert(dscr_reads == 7 * 80 && midr_reads == 7 * 80);
	check_fpscr("0x410fd161");
	puts("PASS: v2 writer refused all 80 S/D/Q views before injection on D16, stale MIDR and non-family targets");
	return 0;
}
#else
static void check_identity(uint32_t midr, bool change)
{
#if defined(MODEL_BANKED)
	struct fixture f = fixture(0x1a);
	struct armv8_debugtui_banked_result result;
	const int unsupported = DEBUGTUI_BANKED_UNSUPPORTED;
#elif defined(MODEL_GIC)
	struct fixture f = fresh(11);
	struct armv8_debugtui_gic_result result;
	const int unsupported = DEBUGTUI_GIC_UNSUPPORTED;
#elif defined(MODEL_PMU)
	struct fixture f = fresh(22);
	struct armv8_debugtui_pmu_result result;
	const int unsupported = DEBUGTUI_PMU_UNSUPPORTED;
#elif defined(MODEL_R52)
	struct fixture f = fresh("midr", 0xee100f10);
	struct armv8_debugtui_r52_result result;
	const int unsupported = DEBUGTUI_R52_UNSUPPORTED;
#elif defined(MODEL_R52_SELECTOR)
	struct fixture f = fresh(0, 24, 3, 1);
	struct armv8_debugtui_r52_selector_result result;
	const int unsupported = DEBUGTUI_R52_IDENTITY_CHANGED;
#elif defined(MODEL_TIMER)
	struct fixture f = fresh(9, 2);
	struct armv8_debugtui_timer_result result;
	const int unsupported = DEBUGTUI_TIMER_UNSUPPORTED;
#elif defined(MODEL_VFP)
	struct fixture f = fresh();
	struct armv8_debugtui_vfp_result result;
	const int unsupported = DEBUGTUI_VFP_UNSUPPORTED;
#else
#error Unknown MIDR model
#endif
	assert(f.midr == R52_PLUS);
	f.midr = midr;
	dscr_reads = midr_reads = 0;
	change_at = change ? 2 : 0;
	bool uncertain = !change;
	unsigned char untouched[sizeof(result)];
	memset(&result, 0xa5, sizeof(result));
	memcpy(untouched, &result, sizeof(result));
#if defined(MODEL_BANKED)
	struct armv8_debugtui_banked_io io = io_for(&f);
	int status = armv8_debugtui_bank_transfer(&io, armv8_debugtui_bank_find("sp_irq"), &result, &uncertain);
#elif defined(MODEL_R52_SELECTOR)
	int status = transfer(&f, 24, &result, &uncertain);
#elif defined(MODEL_VFP)
	int status = transfer(&f, "d0", &result, &uncertain);
#else
	int status = transfer(&f, &result, &uncertain);
#endif
	change_at = 0;
	if (midr != R52_PLUS) {
		assert(status == unsupported && !uncertain);
		assert(dscr_reads == 1 && midr_reads == 1 && f.operations == 2);
	} else {
#ifdef MODEL_R52_SELECTOR
		assert(midr_reads == (change ? 2u : 4u));
		assert(f.writes == (change ? 0u : 2u) && f.selector == f.original);
#else
		assert(midr_reads == 2);
#endif
		if (!change) {
			assert(status == 0 && !uncertain);
#ifdef MODEL_R52_SELECTOR
			assert(result.proof.midr == midr && f.barriers == 3);
#else
			assert(result.midr == midr);
#endif
			return;
		}
		assert(status == -1 && uncertain);
	}
	assert(memcmp(untouched, &result, sizeof(result)) == 0);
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

int main(void)
{
	if (run_suite() != 0)
		return 1;
	check_identity(R52_PLUS, false);
	check_identity(0x410fd034, false); /* Cortex-A53 r0p4 */
	check_identity(0x510fd161, false); /* wrong implementer */
	check_identity(0x410ed161, false); /* wrong architecture */
#ifdef MODEL_PMU
	check_wrong_pmcr(R52_PLUS, 0x41132048);
	check_wrong_pmcr(R52, 0x41162048);
	puts("PASS: D16/IDCODE 13 and D13/IDCODE 16 refused before PMU data");
#endif
	check_identity(R52_PLUS, true);
	puts("PASS: D16 receipt, non-family refusals before injection, D16 to D13 change withheld");
	return 0;
}
#endif
