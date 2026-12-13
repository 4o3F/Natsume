import { Navigate, Route, Routes } from "react-router";

import { RequireAdmin, RequireSession } from "@/auth/require-session";
import { AppLayout } from "@/layout/app-layout";
import { AccountsPage } from "@/pages/accounts-page";
import { DevicesPage } from "@/pages/devices-page";
import { EnrollmentPage } from "@/pages/enrollment-page";
import { EventsPage } from "@/pages/events-page";
import { IncidentsPage } from "@/pages/incidents-page";
import { LoginPage } from "@/pages/login-page";
import { MonitorPage } from "@/pages/monitor-page";
import { PhotoImportsPage } from "@/pages/photo-imports-page";
import { PhotoPage } from "@/pages/photo-page";
import { PhotoSourcesPage } from "@/pages/photo-sources-page";
import { PreparationPage } from "@/pages/preparation-page";
import { PrintQueuePage } from "@/pages/print-queue-page";
import { PrintPrintersPage } from "@/pages/print-printers-page";
import { PrintSourcesPage } from "@/pages/print-sources-page";
import { SeatsPage } from "@/pages/seats-page";
import { TargetsPage } from "@/pages/targets-page";
import { UsersPage } from "@/pages/users-page";
import { WaitingPage } from "@/pages/waiting-page";
import { OperatorLinkPage } from "@/pages/operator-link-page";
import { ChangePasswordPage } from "@/pages/change-password-page";

export function App() {
  return (
    <Routes>
      <Route path="/login" element={<LoginPage />} />
      <Route path="/register" element={<OperatorLinkPage kind="register" />} />
      <Route
        path="/reset-password"
        element={<OperatorLinkPage kind="reset-password" />}
      />
      <Route element={<RequireSession />}>
        <Route element={<AppLayout />}>
          <Route index element={<Navigate to="/seats" replace />} />
          <Route path="/preparation" element={<PreparationPage />} />
          <Route path="/seats" element={<SeatsPage />} />
          <Route path="/accounts" element={<AccountsPage />} />
          <Route
            path="/bindings"
            element={<Navigate to="/devices" replace />}
          />
          <Route path="/devices" element={<DevicesPage />} />
          <Route path="/enrollment" element={<EnrollmentPage />} />
          <Route path="/targets" element={<TargetsPage />} />
          <Route path="/waiting" element={<WaitingPage />} />
          <Route path="/incidents" element={<IncidentsPage />} />
          <Route path="/events" element={<EventsPage />} />
          <Route path="/monitor" element={<MonitorPage />} />
          <Route path="/print" element={<PrintQueuePage />} />
          <Route element={<RequireAdmin />}>
            <Route path="/users" element={<UsersPage />} />
            <Route path="/print/printers" element={<PrintPrintersPage />} />
            <Route path="/print/sources" element={<PrintSourcesPage />} />
            <Route path="/photo" element={<PhotoPage />} />
            <Route path="/photo/imports" element={<PhotoImportsPage />} />
            <Route
              path="/photo/imports/:importId"
              element={<PhotoImportsPage />}
            />
            <Route path="/photo/sources" element={<PhotoSourcesPage />} />
          </Route>
          <Route path="/change-password" element={<ChangePasswordPage />} />
        </Route>
      </Route>
      <Route path="*" element={<Navigate to="/" replace />} />
    </Routes>
  );
}
