/* Compile only against AMD ADLX SDK headers, not shipped or linked into vk-display.
 * Cross-checks the AMD Rust binding slots used by vk-daemon/src/adlx/native.rs. */
#include <stddef.h>
#include "ADLX.h"
#include "IPerformanceMonitoring.h"
#include "ISystem.h"

#define SLOT(T, F, N) _Static_assert(offsetof(T##Vtbl, F) == (N) * sizeof(void *), #T "." #F)
#define ADLX_OUT(T, F, V) _Static_assert(_Generic(((T##Vtbl*)0)->F, ADLX_RESULT (ADLX_STD_CALL *)(T*, V*):1, default:0), #T "." #F)
#define GPU_OUT(T, F, V) _Static_assert(_Generic(((T##Vtbl*)0)->F, ADLX_RESULT (ADLX_STD_CALL *)(T*, IADLXGPU*, V**):1, default:0), #T "." #F)
#define RELEASE(T) SLOT(T, Release, 1); _Static_assert(_Generic(((T##Vtbl*)0)->Release, adlx_long (ADLX_STD_CALL *)(T*):1, default:0), #T ".Release")
#define LIST_BOUND(T, F, N) SLOT(T, F, N); _Static_assert(_Generic(((T##Vtbl*)0)->F, adlx_uint (ADLX_STD_CALL *)(T*):1, default:0), #T "." #F)

_Static_assert(sizeof(adlx_int) == 4 && sizeof(adlx_uint) == 4 && sizeof(adlx_bool) == 1, "integer sizes");
_Static_assert(sizeof(adlx_long) == 4 && sizeof(adlx_double) == 8 && sizeof(adlx_uint64) == 8, "numeric sizes");
_Static_assert(ADLX_OK == 0 && ADLX_ALREADY_ENABLED == 1 && ADLX_ALREADY_INITIALIZED == 2, "result codes");
SLOT(IADLXSystem, GetGPUs, 1); ADLX_OUT(IADLXSystem, GetGPUs, IADLXGPUList*);
SLOT(IADLXSystem, GetPerformanceMonitoringServices, 9); ADLX_OUT(IADLXSystem, GetPerformanceMonitoringServices, IADLXPerformanceMonitoringServices*);
RELEASE(IADLXGPUList); RELEASE(IADLXGPU); RELEASE(IADLXPerformanceMonitoringServices);
RELEASE(IADLXGPUMetrics); RELEASE(IADLXGPUMetricsSupport);
LIST_BOUND(IADLXGPUList, Size, 3); LIST_BOUND(IADLXGPUList, Begin, 5); LIST_BOUND(IADLXGPUList, End, 6);
SLOT(IADLXGPUList, At_GPUList, 11);
_Static_assert(_Generic(((IADLXGPUListVtbl*)0)->At_GPUList, ADLX_RESULT (ADLX_STD_CALL *)(IADLXGPUList*, adlx_uint, IADLXGPU**):1, default:0), "At_GPUList");
SLOT(IADLXGPU, Name, 7); ADLX_OUT(IADLXGPU, Name, const char*);
SLOT(IADLXGPU, TotalVRAM, 11); ADLX_OUT(IADLXGPU, TotalVRAM, adlx_uint);
SLOT(IADLXGPU, UniqueId, 18); ADLX_OUT(IADLXGPU, UniqueId, adlx_int);
SLOT(IADLXPerformanceMonitoringServices, GetCurrentGPUMetrics, 18); GPU_OUT(IADLXPerformanceMonitoringServices, GetCurrentGPUMetrics, IADLXGPUMetrics);
SLOT(IADLXPerformanceMonitoringServices, GetSupportedGPUMetrics, 21); GPU_OUT(IADLXPerformanceMonitoringServices, GetSupportedGPUMetrics, IADLXGPUMetricsSupport);
SLOT(IADLXGPUMetricsSupport, IsSupportedGPUUsage, 3); ADLX_OUT(IADLXGPUMetricsSupport, IsSupportedGPUUsage, adlx_bool);
SLOT(IADLXGPUMetricsSupport, IsSupportedGPUTemperature, 6); ADLX_OUT(IADLXGPUMetricsSupport, IsSupportedGPUTemperature, adlx_bool);
SLOT(IADLXGPUMetricsSupport, IsSupportedGPUPower, 8); ADLX_OUT(IADLXGPUMetricsSupport, IsSupportedGPUPower, adlx_bool);
SLOT(IADLXGPUMetricsSupport, IsSupportedGPUTotalBoardPower, 9); ADLX_OUT(IADLXGPUMetricsSupport, IsSupportedGPUTotalBoardPower, adlx_bool);
SLOT(IADLXGPUMetricsSupport, IsSupportedGPUVRAM, 11); ADLX_OUT(IADLXGPUMetricsSupport, IsSupportedGPUVRAM, adlx_bool);
SLOT(IADLXGPUMetrics, GPUUsage, 4); ADLX_OUT(IADLXGPUMetrics, GPUUsage, adlx_double);
SLOT(IADLXGPUMetrics, GPUTemperature, 7); ADLX_OUT(IADLXGPUMetrics, GPUTemperature, adlx_double);
SLOT(IADLXGPUMetrics, GPUPower, 9); ADLX_OUT(IADLXGPUMetrics, GPUPower, adlx_double);
SLOT(IADLXGPUMetrics, GPUTotalBoardPower, 10); ADLX_OUT(IADLXGPUMetrics, GPUTotalBoardPower, adlx_double);
SLOT(IADLXGPUMetrics, GPUVRAM, 12); ADLX_OUT(IADLXGPUMetrics, GPUVRAM, adlx_int);

_Static_assert(_Generic((ADLXQueryFullVersion_Fn)0, ADLX_RESULT (ADLX_CDECL_CALL *)(adlx_uint64*):1, default:0), "Query");
_Static_assert(_Generic((ADLXInitialize_Fn)0, ADLX_RESULT (ADLX_CDECL_CALL *)(adlx_uint64, IADLXSystem**):1, default:0), "Initialize");
_Static_assert(_Generic((ADLXInitialize2_Fn)0, ADLX_RESULT (ADLX_CDECL_CALL *)(adlx_uint64, IADLXSystem**, IADLMapping**):1, default:0), "Initialize2");
_Static_assert(_Generic((ADLXTerminate_Fn)0, ADLX_RESULT (ADLX_CDECL_CALL *)(void):1, default:0), "Terminate");
